#!/usr/bin/env node
// A developer looks at a new app in the preview's own page, in a real browser, at desktop and phone size.
// scripts/v3-acceptance/app_journey.py starts `elastos capsule dev` and calls this with its address.
import assert from "node:assert/strict";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

const [address, bundle] = process.argv.slice(2);
assert(address && bundle, "usage: app-preview-browser.mjs <preview address> <bundle CID>");
const sizes = { desktop: { width: 1440, height: 900 }, phone: { width: 390, height: 844 } };
const wait = { timeout: 60000 };

let browser;
try {
  browser = await requireProductSmokePlaywright().chromium.launch(productSmokeLaunchOptions());
} catch (error) {
  console.error("BROWSER DID NOT START", error);
  process.exit(1);
}
try {
  let presses = 0;
  for (const [size, viewport] of Object.entries(sizes)) {
    const context = await browser.newContext({ viewport });
    const page = await context.newPage();
    // The page's policy blocks what it does not know; the browser says so on its console.
    const errors = [];
    page.on("pageerror", (error) => errors.push(String(error)));
    page.on("console", (message) => {
      // The browser asks every site for an icon by itself.
      const icon = `${message.text()} ${message.location().url}`.includes("/favicon.ico");
      if (message.type() === "error" && !icon) errors.push(message.text());
    });
    assert((await page.goto(address)).ok());
    const app = page.locator("#dev-frame-root");
    const shows = (text) => app.getByText(text).first().waitFor({ state: "visible", ...wait });
    await page.locator("#dev-verification").getByText("Loader verified").waitFor({ state: "visible", ...wait });
    assert((await page.locator("#dev-verification").innerText()).includes(bundle), `${size}: another app's name`);
    await app.getByRole("heading", { name: "Starter" }).waitFor({ state: "visible", ...wait });
    await shows(`Presses: ${presses}`);
    await app.locator('button[data-action="increment"]').click(wait);
    presses += 1;
    await shows(`Presses: ${presses}`);
    const note = `seen in a browser, ${size} 🍎`;
    await app.locator("textarea").fill(note, wait);
    await app.locator("form button[type=submit]").click(wait);
    await shows(note);
    const wider = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    assert(wider <= 0, `${size}: the page is ${wider} px wider than its screen`);
    assert.deepEqual(errors, [], size);
    await context.close();
    console.log(`PASS ${size}`);
  }
} finally {
  await browser.close();
}
