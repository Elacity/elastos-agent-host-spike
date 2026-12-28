// Home's desktop for somebody who uses the keyboard, and for somebody who chose
// another look: what is opened can be used, and what is written can be read.
import assert from "node:assert/strict";
import test from "node:test";
import { startHome } from "./lib/home-desktop-fixture.mjs";
import { lowestContrast } from "./lib/lowest-contrast.mjs";

test("Apps that a keyboard opened can be chosen and started with it", { timeout: 90_000 }, async (t) => {
  const home = await startHome(t), { desktop, page, windowOf } = await home.visit();
  const apps = (open) => desktop.locator(`#launcher[data-open="${open}"]`).waitFor({ state: "attached", timeout: 5_000 }), toggle = desktop.locator("#launcher-toggle");
  const focused = () => desktop.evaluate(() => document.activeElement.dataset.target || document.activeElement.id);
  const chosen = () => desktop.locator("#launcher-grid .launcher-card.selected").getAttribute("data-target");
  const open = async () => {
    await toggle.focus();
    await page.keyboard.press("Enter");
    await desktop.locator("#launcher-grid .launcher-card:focus").waitFor({ timeout: 5_000 });
  };
  await open();
  await apps(true);
  const cards = await desktop.locator("#launcher-grid .launcher-card").evaluateAll((all) => all.map((card) => card.dataset.target));
  assert.ok(cards.length >= 2, "there is something to choose from");
  assert.equal(await focused(), cards[0]);
  // The marked app is always the one that Enter would open.
  for (const [key, at] of [["ArrowRight", 1], ["ArrowLeft", 0], ["ArrowDown", 1], ["ArrowUp", 0], ["Tab", 1]]) {
    await page.keyboard.press(key);
    assert.deepEqual([await focused(), await chosen()], [cards[at], cards[at]], key);
  }
  // Home's news draws the apps anew.
  await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
  await page.waitForResponse((answer) => answer.url().endsWith("/api/apps/home/summary"));
  await page.evaluate(() => fetch("/api/auth/passkeys"));
  assert.equal(await focused(), cards[1], "the keyboard keeps its place");
  await page.keyboard.press("Escape");
  await apps(false);
  assert.equal(await focused(), "launcher-toggle");
  await open();
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("Enter");
  await windowOf(cards[1]).waitFor();
  await apps(false);
  assert.deepEqual(home.errors, []);
});

const dress = (desktop, { theme = "dark", accent = "blue" }) => desktop.evaluate(([light, colour]) => {
  const { documentElement: html } = document;
  if (light) html.dataset.elTheme = "light"; else delete html.dataset.elTheme;
  html.dataset.elAccent = colour;
  for (const motion of document.getAnimations()) motion.finish();
}, [theme === "light", accent]);

test("the names of open apps in a phone's Overview can be read in both looks", { timeout: 90_000 }, async (t) => {
  const home = await startHome(t), view = await home.visit({ viewport: { width: 390, height: 844 }, phone: true });
  await view.open("library");
  await view.page.keyboard.press("F3");
  await view.desktop.locator(".expose-caption").waitFor();
  for (const theme of ["light", "dark"]) {
    await dress(view.desktop, { theme });
    const { count, lowest, worst } = await view.desktop.evaluate(lowestContrast, ".expose-caption-label");
    assert.equal(count, 1);
    assert.ok(lowest >= 4.5, `${theme}: "${worst}" has ${lowest.toFixed(2)} : 1`);
  }
  assert.deepEqual(home.errors, []);
});

test("the chosen line of a menu can be read with every accent", { timeout: 90_000 }, async (t) => {
  const home = await startHome(t), { desktop, page } = await home.visit();
  const measure = async (what, selector) => {
    for (const theme of ["light", "dark"]) for (const accent of ["blue", "purple", "pink", "red", "orange", "yellow", "green", "graphite"]) {
      await dress(desktop, { theme, accent });
      const { count, lowest, worst } = await desktop.evaluate(lowestContrast, selector);
      assert.ok(count > 0, `${what} is there`);
      // As much as the ink of an accent has on its buttons.
      assert.ok(lowest >= 3, `${what}, ${theme}, ${accent}: "${worst}" has ${lowest.toFixed(2)} : 1`);
    }
  };
  await desktop.locator("#toolbar-home").focus();
  await page.keyboard.press("ArrowDown");
  await measure("the ElastOS menu", "#toolbar-identity-menu .toolbar-identity-item:focus-visible, #toolbar-identity-menu .toolbar-identity-item:focus-visible *");
  await page.keyboard.press("Escape");
  await desktop.locator("#desktop").click({ button: "right", position: { x: 700, y: 300 } });
  await desktop.locator("#desktop-context-menu .context-menu-item").first().hover();
  await measure("the menu of the desktop", "#desktop-context-menu .context-menu-item:hover, #desktop-context-menu .context-menu-item:hover *");
  await page.keyboard.press("Escape");
  await desktop.locator("#toolbar-spotlight").click();
  await page.keyboard.type("Mark");
  await desktop.locator('.spotlight-item[aria-selected="true"]').waitFor();
  await measure("the first answer of Search", '.spotlight-item[aria-selected="true"] :is(.spotlight-title, .spotlight-detail)');
  assert.deepEqual(home.errors, []);
});
