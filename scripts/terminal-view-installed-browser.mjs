#!/usr/bin/env node
// The owner uses Home's Terminal view in Home's own page, in a real browser at desktop and phone size.
// scripts/v3-acceptance/path-19-wallet-browser-games-and-views.py starts the installed Home, in which Terminal is
// already this person's view, and calls this.
import assert from "node:assert/strict";
import { failed, watchHome } from "./lib/app4-home.mjs";
import { readFileSync } from "node:fs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

const [base] = process.argv.slice(2);
assert(base, "usage: terminal-view-installed-browser.mjs <Home address>");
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

const context = await browser.newContext({ viewport: sizes.desktop });
const page = await context.newPage();
const cdp = await context.newCDPSession(page);
const watch = watchHome(page, base, cdp);
await cdp.send("Debugger.enable");
await cdp.send("WebAuthn.enable");
const { authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", { options: {
  protocol: "ctap2", transport: "internal", hasResidentKey: true,
  hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true,
} });
await cdp.send("WebAuthn.addCredential", { authenticatorId, credential: {
  credentialId: id, isResidentCredential: true, rpId: "localhost", privateKey: key, signCount: count,
  userHandle: Buffer.from(name).toString("base64"),
} });

const view = page.locator("#home-view-frame");
const desktop = page.locator("#desktop");
let step = "keyboard commands";
function passed(next) {
  watch.check();
  console.log(`PASS ${step}`);
  step = next;
}

async function signIn() {
  assert((await page.goto(`${base}/home/`)).ok());
  watch.check();
  await page.locator("#home-unlock-person").waitFor({ state: "visible", ...wait });
  await page.locator("#home-unlock-person").click();
}

async function terminalFills(size, words = "Hello, ") {
  await view.getByText(words, { exact: false }).first().waitFor({ state: "visible", ...wait });
  assert.equal(await desktop.isVisible(), false, "the desktop is not behind Terminal");
  assert.equal(await page.locator("#shell-host-recovery").isVisible(), false, "Home reports no trouble");
  const box = await view.boundingBox();
  assert(box.x === 0 && box.y === 0 && box.width === size.width && box.height === size.height,
    `Terminal fills Home: ${JSON.stringify(box)}`);
  const wide = await view.evaluate((node) => node.scrollWidth - node.clientWidth);
  assert(wide <= 0, `Terminal is ${wide} pixels too wide`);
}

async function type(line) {
  const field = view.getByLabel("Type a command, or help");
  await field.fill(line);
  await field.press("Enter");
}

try {
  await signIn();
  await terminalFills(sizes.desktop);
  assert.match(await view.locator("h2").first().textContent(), /^Terminal$/);
  await type("help");
  await view.getByRole("cell", { name: "sign out", exact: true }).waitFor({ state: "visible", ...wait });
  // The field keeps the keyboard, so the next command needs no click.
  await page.waitForFunction(() => document.activeElement?.tagName === "TEXTAREA" && document.activeElement.value === "", null, wait);
  await page.keyboard.type("apps");
  await page.keyboard.press("Enter");
  await view.getByRole("heading", { name: "Apps", exact: true }).waitFor({ state: "visible", ...wait });
  passed("phone controls");

  await page.setViewportSize(sizes.phone);
  await type("home");
  await terminalFills(sizes.phone);
  await view.getByLabel("Show").selectOption("system");
  await view.getByRole("heading", { name: "System", exact: true }).waitFor({ state: "visible", ...wait });
  for (const button of await view.getByRole("button").all()) {
    const box = await button.boundingBox();
    if (box) assert(box.width >= 44 && box.height >= 44, `a button is large enough for a finger: ${JSON.stringify(box)}`);
  }
  passed("saved Terminal");

  watch.reload();
  assert((await page.reload()).ok());
  await terminalFills(sizes.phone, "This view is Terminal.");
  await page.setViewportSize(sizes.desktop);
  passed("System from Terminal");

  // Home's page opens the app, on the desktop, and only after the press.
  // The first page has no such button, so the one that is pressed belongs to the answer.
  await type("home");
  await terminalFills(sizes.desktop);
  assert.equal(await view.getByRole("button", { name: "Open System", exact: true }).count(), 0);
  await type("open system");
  await view.getByRole("button", { name: "Open System", exact: true }).click();
  await desktop.waitFor({ state: "visible", ...wait });
  const system = page.locator('.window[data-target="system"]');
  await system.waitFor({ state: "visible", ...wait });
  assert.equal(await view.isVisible(), false, "Terminal made room for the desktop");
  passed("return to Terminal");

  const hello = page.locator('[data-id="wish.around"]');
  await hello.waitFor({ state: "visible", timeout: 10000 }).catch(() => {});
  if (await hello.isVisible()) await hello.click(wait);
  await system.getByRole("option", { name: /^Home view/ }).click(wait);
  await system.getByRole("button", { name: "Terminal", exact: true }).click(wait);
  await terminalFills(sizes.desktop, "Open System");
  await type("home");
  await terminalFills(sizes.desktop);
  await view.getByRole("button", { name: "Sign out", exact: true }).click();
  const ask = view.locator("dialog[open]");
  await ask.getByText("Sign out of this Home?").waitFor({ state: "visible", ...wait });
  watch.reload();
  await ask.getByRole("button", { name: "Confirm", exact: true }).click();
  await page.locator("#home-unlock-person").waitFor({ state: "visible", ...wait });
  assert.equal(await view.isVisible(), false, "nothing of the person stays on the screen");
  passed("Terminal cleanup");
  watch.check();
} catch (error) {
  failed(error, watch, step);
} finally {
  await browser.close();
}
