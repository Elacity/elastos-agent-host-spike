// The menus and the list of apps show only what does something, and a new
// Home starts with the apps of every day.
import assert from "node:assert/strict";
import test from "node:test";
import { APPS, startHomePages } from "./lib/home-pages-fixture.mjs";

test("no trial page stands in the menu or among the apps", { timeout: 90_000 }, async (t) => {
  const home = await startHomePages(t);
  const { desktop, page } = await home.visit();
  await desktop.locator("#toolbar-home").click();
  const entries = await desktop.locator("#toolbar-identity-menu [role=menuitem]:visible").allTextContents();
  assert.ok(entries.some((entry) => entry.includes("Lock Screen")), "the menu is open");
  for (const trial of ["Versions", "Approval"]) assert.ok(!entries.some((entry) => entry.trim() === trial), `${trial}: ${entries}`);
  await page.keyboard.press("Escape");
  await desktop.locator("#launcher-toggle").click();
  const cards = desktop.locator("#launcher-grid .launcher-card");
  await cards.first().waitFor();
  assert.deepEqual((await cards.locator(".launcher-card-title").allTextContents()).sort(), [APPS.assistant, APPS.inbox].sort());
  assert.equal(await desktop.getByText("Demo", { exact: true }).isVisible(), false);
  // Every press of a key lands on an app that can be seen.
  for (let press = 0; press < 3; press += 1) {
    await page.keyboard.press("ArrowRight");
    assert.equal(await desktop.locator('#launcher-grid [aria-selected="true"]').isVisible(), true);
  }
  assert.deepEqual(home.errors, []);
});

test("the Dock of a new Home holds the apps of every day, a chosen Dock stays", { timeout: 90_000 }, async (t) => {
  const home = await startHomePages(t);
  const order = async (phone) => {
    const { context, desktop } = await home.visit({ phone });
    const found = await desktop.locator("#taskbar-targets .taskbar-item[data-target]").evaluateAll((items) => items.map((item) => item.dataset.target));
    await context.close();
    return found;
  };
  assert.deepEqual(await order(false), ["chat-room", "people", "browser", "library", "wallet", "marketplace", "system"]);
  assert.deepEqual(await order(true), ["chat-room", "people", "browser", "library"]);
  home.layout = { taskbar: ["system", "wallet"], desktop: {}, desktopLabels: {}, desktopHidden: Object.keys(APPS),
    desktopIconsVisible: true, setupReminderDismissed: true };
  assert.deepEqual(await order(false), ["system", "wallet"]);
  assert.deepEqual(home.errors, []);
});
