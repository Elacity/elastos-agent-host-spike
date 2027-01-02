#!/usr/bin/env node
// A person uses the sealed Browser in Home's own page, in a real browser at desktop and phone size: they open it, type an
// address, read the menu and the settings, and close it. Where this Home has a Browser Engine they also see the website
// move, type into it, and open a second tab; and at the desktop they give a website the file that it asks for, and no other.
// scripts/v3-acceptance/path-32-browser.py starts the installed Home, lets the owner allow websites, and calls this.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";
import { openScreen, outside, readyDesktop, screensOf } from "./lib/home-place.mjs";

const [base] = process.argv.slice(2);
assert(base, "usage: browser-large-screen-browser.mjs <Home address>");
const { name, id, key, count } = JSON.parse(readFileSync(0, "utf8")); // from the test, which made the account
const sizes = { desktop: { width: 1440, height: 900 }, phone: { width: 390, height: 844 } };
const wait = { timeout: 60_000 };

let browser;
try {
  browser = await requireProductSmokePlaywright().chromium.launch(productSmokeLaunchOptions());
} catch (error) {
  console.error("BROWSER DID NOT START", error);
  process.exit(1);
}

// Each size is a browser of its own, as a phone is.
async function signIn(size, signCount) {
  const context = await browser.newContext({ viewport: size });
  const page = await context.newPage();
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
  await page.waitForFunction(() => document.body?.dataset.homeStatus === "ready"
    && document.body.dataset.homeAuthority === "signed", null, wait);
  const shell = await readyDesktop(page, wait);
  return { page, shell };
}

// An app goes on for whoever is still signed in somewhere, also without its page. So this browser signs out before it goes.
async function signOut({ page }) {
  const status = await page.evaluate(async () => {
    const post = (what, token) => fetch(`/api/auth/sessions/${what}`, { method: "POST", credentials: "same-origin", body: "{}",
      headers: { "content-type": "application/json", ...(token ? { "x-elastos-home-token": token } : {}) } });
    const { home_token: token } = await (await post("refresh")).json();
    return (await post("sign-out", token)).status;
  });
  assert.equal(status, 200, "the person can sign out");
}

async function until(what, look, seconds = 60) {
  const deadline = Date.now() + seconds * 1000;
  while (Date.now() < deadline) {
    const found = await look();
    if (found) return found;
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  throw new Error(`${what} does not come`);
}

async function fits(frame, what) {
  const [across, down] = await outside(frame);
  assert(across <= 1, `${what} does not scroll sideways: ${across}`);
  return down;
}

const open = ({ shell }) => openScreen(shell, "browser", { wait });

// Two public pages with a field for a file, old and small. One of them is enough. Nothing is sent: the file only comes
// into the field, and nobody presses the page's own button. `tabs` is how often Tab is pressed until the field has the keys.
const ASKING = [
  { address: "cgi-lib.berkeley.edu/ex/fup.html", site: "cgi-lib.berkeley.edu", title: "Sample File Upload Form", tabs: 1 },
  { address: "the-internet.herokuapp.com/upload", site: "the-internet.herokuapp.com", title: "The Internet", tabs: 4 },
];

// With the keyboard: Tab goes to the field, and Enter or Space presses it, as in every browser.
async function asksForFile(page, frame, site, tabs, press) {
  await frame.locator(".service-display-keyboard").focus();
  for (let step = 0; step < tabs; step += 1) await page.keyboard.press("Tab");
  await page.keyboard.press(press);
  const sheet = frame.getByRole("dialog").filter({ hasText: "asks for a file" });
  await sheet.waitFor({ state: "visible", ...wait });
  const words = (await sheet.innerText()).replace(/[\u2066-\u2069]/g, "");
  assert(words.includes(`${site} asks for a file`), `the sheet names ${site}: ${words}`);
  return sheet;
}

async function givesAFile(page, frame, address) {
  // Only a wait that ran out says that something did not come. Everything else is a fault, and stops the walk.
  const comes = (what) => what.waitFor({ state: "visible", ...wait }).then(() => true, (error) => {
    if (error?.name !== "TimeoutError") throw error;
    return false;
  });
  const began = [];
  const opens = async ({ address: at, title }) => {
    await address.fill(at);
    await page.keyboard.press("Enter");
    if (!await comes(frame.getByRole("tab", { name: title }))) return false;
    began.push(at);
    // The page is whole when Browser offers to load it again.
    return comes(frame.getByRole("button", { name: "Load again" }));
  };
  let website = null;
  for (const one of ASKING) if (!website && await opens(one)) website = one;
  assert(website || !began.length, `a website gave its title, and Browser never showed it whole: ${began.join(" ")}`);
  // The walk asks the same websites from its own computer: only when they are silent there too is this not Browser's doing.
  assert(website, `NO WEBSITE OPENED: ${ASKING.map((one) => one.address).join(" ")}`);
  const nothingWrong = async () => {
    const said = await frame.locator(".s-tone-bad").evaluateAll((all) => all.filter((it) => it.offsetParent).map((it) => it.textContent));
    assert.deepEqual(said, [], "Browser and Home have nothing to complain about");
  };
  const sheet = await asksForFile(page, frame, website.site, website.tabs, "Enter");
  await sheet.getByRole("button", { name: "Choose a file" }).click();
  const chooser = page.waitForEvent("filechooser", wait);
  await frame.getByRole("button", { name: "From this device" }).click();
  await (await chooser).setFiles({ name: "plan.txt", mimeType: "text/plain", buffer: Buffer.from("a plan") });
  await sheet.waitFor({ state: "hidden", ...wait });
  await nothingWrong();

  // The field still has the keys. Space reaches the website as a key too: it asks again, and this time a no. It is not asked a third time.
  await (await asksForFile(page, frame, website.site, 0, "Space")).getByRole("button", { name: "Give no file" }).click();
  await sheet.waitFor({ state: "hidden", ...wait });
  assert(!await sheet.waitFor({ state: "visible", timeout: 6000 }).then(() => true, () => false), "a no is the end of it");
  await nothingWrong();
}

async function useBrowser(at, size, phone) {
  const { page, shell } = at;
  const frame = await open(at);
  const address = frame.getByRole("textbox", { name: "Website address" });
  await address.waitFor({ state: "visible", ...wait });
  await fits(frame, "Browser");

  // A wrong address is answered in words, and what was typed stays to be put right.
  await address.fill("file:///etc/passwd");
  await page.keyboard.press("Enter");
  await frame.getByText("Browser opens addresses that begin with http or https.").waitFor({ state: "visible", ...wait });
  await frame.getByRole("button", { name: "OK", exact: true }).click();

  // With the keyboard alone: the menu, the settings, and back.
  await frame.getByRole("button", { name: "More" }).press("Enter");
  await frame.getByRole("menuitem", { name: "Settings" }).waitFor({ state: "visible", ...wait });
  await frame.getByRole("menuitem", { name: "Settings" }).click();
  await frame.getByText("Browser may open websites.").waitFor({ state: "visible", ...wait });
  await fits(frame, "Browser's settings");
  await page.keyboard.press("Escape");
  await frame.locator("dialog[open]").waitFor({ state: "hidden", ...wait });

  await address.fill("example.com");
  await page.keyboard.press("Enter");
  const video = frame.locator(".s-service video");
  const answer = await until("the website or a word about it", async () => {
    if (await video.isVisible() && await video.evaluate((node) => node.videoWidth > 0)) return "website";
    return await frame.getByRole("button", { name: "OK", exact: true }).isVisible() && "word";
  }, 420);
  if (answer === "website") {
    const before = await video.evaluate((node) => node.currentTime);
    await until("a picture that moves", () => video.evaluate((node, then) => node.currentTime > then, before));
    const box = await video.boundingBox();
    assert(box.width >= size.width * (phone ? 0.95 : 0.5), `the website fills its window: ${box.width}`);
    if (phone) await frame.getByRole("button", { name: "More" }).click();
    await (phone ? frame.getByRole("menuitem", { name: "New tab" }) : frame.getByRole("button", { name: "New tab" })).click();
    await address.fill("example.org");
    await page.keyboard.press("Enter");
    const tabs = frame.getByRole("button", { name: /All tabs/ });
    await until("a second tab", async () => /2/.test(await tabs.textContent()));
    await tabs.click();
    await frame.getByRole("dialog").getByText("example.org").first().waitFor({ state: "visible", ...wait });
    await page.keyboard.press("Escape");
    await frame.locator("dialog[open]").waitFor({ state: "hidden", ...wait });
    if (!phone) await givesAFile(page, frame, address);
  }
  await fits(frame, "Browser after an address");

  // Put away and opened again it is the same Browser, and closing the window ends it.
  if (!phone) {
    const window = shell.locator('.window[data-target="browser"]');
    await window.locator("[data-action='minimize']").click(wait);
    await address.waitFor({ state: "hidden", ...wait });
    await open(at);
    // The same picture of the same Browser: what was found in it before is still there.
    await address.waitFor({ state: "visible", ...wait });
    assert.equal(await window.count(), 1);
    await until("the end of the window", async () => {
      await window.locator("[data-action='close']").click({ timeout: 1000 }).catch(() => {});
      return await window.count() === 0;
    });
  }
  console.log(`PASS Browser at ${size.width}x${size.height}: ${answer}${answer === "website" && !phone ? ", and it got its file" : ""}`);
}

let at;
try {
  for (const [number, [kind, size]] of Object.entries(sizes).entries()) {
    at = await signIn(size, count + number * 100);
    await useBrowser(at, size, kind === "phone");
    await signOut(at);
    await at.page.context().close();
  }
} catch (error) {
  const shown = await (at && screensOf(at.shell, "browser").last())?.innerText({ timeout: 5000 }).catch(() => "nothing");
  console.error(`Browser's window showed at ${at?.page.viewportSize()?.width}: ${shown ?? "no window"}`);
  throw error;
} finally {
  await browser.close();
}
