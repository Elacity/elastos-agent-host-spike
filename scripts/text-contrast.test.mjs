// Small explanations and the chosen entry of a list can be read in both looks:
// 4.5 : 1 against what lies behind them (WCAG AA for small text). The apps that
// Home draws in its own panel, People too, are measured in home-frame-layout-smoke.mjs.
import assert from "node:assert/strict";
import test, { after, before } from "node:test";
import { json, openAppPages } from "./lib/app-page-fixture.mjs";
import { lowestContrast } from "./lib/lowest-contrast.mjs";

let pages;
before(async () => { pages = await openAppPages(); });
after(() => pages?.close());

const TEXTS = {
  system: { explanation: ".settings-content .pc2-card-sublabel", "chosen entry": ".settings-sidebar-item.active .settings-sidebar-text" },
  wallet: { explanation: ".wallet-state, .eyebrow" },
  marketplace: { "chosen entry": ".store-nav-item.selected" },
  inbox: { "chosen entry": ".summary-card.active span, .summary-card.active strong" },
};

for (const [app, texts] of Object.entries(TEXTS)) {
  test(`${app}: ${Object.keys(texts).join(" and ")} can be read in the light and in the dark look`, async () => {
    const context = await pages.browser.newContext({ viewport: { width: 1200, height: 800 } });
    const page = await context.newPage();
    await page.route("**/api/**", (route) => json(route, {}, 503));
    await page.goto(`${pages.origin}/apps/${app}/?home_origin=${encodeURIComponent("https://home.example")}#home_token=fixture`);
    // All parts of System at once: its explanations stand on each of them.
    await page.addStyleTag({ content: ".settings-content { display: block !important; }" });
    for (const [what, selector] of Object.entries(texts)) {
      await page.locator(selector).locator("visible=true").first().waitFor();
      for (const theme of ["light", "dark"]) {
        await page.evaluate((name) => {
          if (name === "light") document.documentElement.setAttribute("data-el-theme", "light");
          else document.documentElement.removeAttribute("data-el-theme");
          // A colour on its way to the other look is no colour to measure.
          for (const motion of document.getAnimations()) motion.finish();
        }, theme);
        const { count, lowest, worst } = await page.evaluate(lowestContrast, selector);
        assert.ok(count > 0, `${app} shows its ${what}`);
        assert.ok(lowest >= 4.5, `${app}, ${theme}: ${what} "${worst}" has ${lowest.toFixed(2)} : 1`);
      }
    }
    await context.close();
  });
}
