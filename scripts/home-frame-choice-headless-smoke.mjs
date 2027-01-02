import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { spoken } from "./words.mjs";

const { chromium } = await importProductSmokePlaywright();
const browser = await chromium.launch(productSmokeLaunchOptions());
try {
  const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
  const source = spoken(readFileSync(new URL("../capsules/home/browser/home-frame.js", import.meta.url), "utf8"));
  await page.setContent('<section id="frame" data-app="notes"></section>');
  await page.addScriptTag({ type: "module", content: source + `
    window.sent = [];
    window.repaint = (revision) => paintFrame(document.querySelector("#frame"), {
      revision,
      nodes: [
        { kind: "toggle", action: "alerts", spans: [{text: "Alerts"}], checked: false, disabled: false },
        { kind: "select", action: "mode", spans: [{text: "Mode"}], options: ["quiet", "loud"],
          selected: "quiet", disabled: false },
      ],
    }, null, null, () => true, null, (event) => window.sent.push(event));
    window.repaint(1);
  ` });
  await page.waitForFunction(() => typeof window.repaint === "function");
  const toggle = page.getByRole("checkbox", { name: "Alerts" });
  const select = page.getByRole("combobox", { name: "Mode" });
  await toggle.press("Space");
  // The first letter chooses on every system. On a Mac an arrow key opens the
  // system's own menu and changes nothing yet; on Linux it changes the value.
  await select.press("l");
  await page.evaluate(() => window.repaint(2));
  await toggle.click();
  // Expose the native options in the viewport so the pointer can click one
  // without depending on the desktop's out-of-page popup menu.
  await select.evaluate((control) => { control.size = 2; });
  await page.getByRole("option", { name: "loud" }).click();
  assert.deepEqual(await page.evaluate(() => window.sent), [
    { app: "notes", revision: 1, action: "alerts", value: true },
    { app: "notes", revision: 1, action: "mode", value: "loud" },
    { app: "notes", revision: 2, action: "alerts", value: true },
    { app: "notes", revision: 2, action: "mode", value: "loud" },
  ]);
} finally {
  await browser.close();
}
