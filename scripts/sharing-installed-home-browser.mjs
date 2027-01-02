#!/usr/bin/env node
// The owner of an installed Home opens Sharing from Home's own page of System in a real browser, shares the AI model of
// this computer and stops again, at desktop and at phone size. Every step is a click. Path 18 of scripts/v3-acceptance
// runs this.
import assert from "node:assert/strict";
import { contentOf } from "./lib/home-place.mjs";
import { inInstalledHome, wait } from "./lib/installed-home-browser.mjs";

await inInstalledHome("sharing", async ({ page, shell, step, shot }) => {
  step("open System");
  const frame = await system(page, shell);
  for (const [size, viewport] of [["desktop", null], ["phone", { width: 390, height: 844 }]]) {
    step(`share at ${size} size`);
    if (viewport) await page.setViewportSize(viewport);
    await share({ page, shell, shot }, frame, size);
  }
});

async function system(page, shell) {
  // System is an app. Its menu leads to Home's own page, which has Sharing too.
  await shell.locator('[data-id="dock.app.system"], [data-id="tile.system"]').filter({ visible: true }).first().click({ button: "right" });
  await shell.getByRole("menuitem", { name: "Passkeys and Recovery…" }).click(wait);
  const holder = shell.locator('section.window[data-target="system"] .window-frame[data-frame="settings"]');
  await holder.waitFor({ state: "visible", ...wait });
  return contentOf(holder, wait);
}

async function share({ page, shell, shot }, frame, size) {
  // A wide window shows the menu, a narrow one the button that opens it. Home's page can be there before its window has
  // its size, so what stands there at first may be gone at the press. The size says which of the two comes.
  const press = async (one) => {
    await one.waitFor({ state: "visible", ...wait });
    await one.click();
  };
  if (size === "phone") {
    await frame.locator('#system-sidebar[data-el-drawer-state="closed"]').waitFor({ state: "attached", ...wait });
    await press(frame.locator('[data-el-drawer-toggle="system-sidebar"]'));
  }
  await press(frame.locator('[data-settings="sharing"]').first());
  await frame.locator("#sharing-mine").click();
  const window = shell.locator('.window[data-target="system"]').filter({ has: shell.locator('[data-frame="screen"]') });
  const model = window.getByRole("switch", { name: "AI model", exact: true });
  const ready = async () => {
    await window.getByRole("heading", { name: "Sharing", exact: true }).waitFor({ state: "visible", ...wait });
    await window.getByRole("region", { name: "What you share", exact: true }).waitFor({ state: "visible", ...wait });
    await window.getByRole("region", { name: "What your contacts share" }).waitFor({ state: "visible", ...wait });
  };
  const close = async () => {
    // A window that just opened under the pointer takes no press on Close for a moment, so that one press closes one window.
    await window.evaluate((node) => new Promise((done) => {
      const look = () => performance.now() >= (Number(node.dataset.closeGuardUntil) || 0) ? done() : requestAnimationFrame(look);
      look();
    }));
    await window.locator('[data-action="close"]').click();
    await window.waitFor({ state: "hidden", ...wait });
  };
  await ready();
  assert.equal(await model.getAttribute("aria-checked"), "false");
  await model.click();
  await window.getByText("Your contacts can now ask for: AI model.", { exact: true }).waitFor({ state: "visible", ...wait });
  assert.equal(await model.getAttribute("aria-checked"), "true");
  const box = await model.boundingBox();
  assert(box && box.x >= 0 && box.x + box.width <= page.viewportSize().width + 1, `the switch fits: ${JSON.stringify(box)}`);
  await shot(`${size}-shared`);
  // It asks first, and Cancel leaves things as they are.
  const question = window.getByRole("dialog", { name: "Stop sharing AI model?" });
  await model.click();
  await question.getByText("Your contacts can no longer start to use it.").waitFor({ state: "visible", ...wait });
  await question.getByRole("button", { name: "Cancel" }).click();
  await question.waitFor({ state: "hidden", ...wait });
  assert.equal(await model.getAttribute("aria-checked"), "true");
  await model.click();
  await question.getByRole("button", { name: "Stop sharing" }).click();
  await window.getByText("No longer shared: AI model.", { exact: true }).waitFor({ state: "visible", ...wait });
  assert.equal(await model.getAttribute("aria-checked"), "false");
  await close();
  await frame.locator("#sharing-people").click();
  await ready();
  assert.equal(await model.getAttribute("aria-checked"), "false");
  await close();
  console.log(`PASS ${size}: System > Sharing shares the AI model and stops again`);
}
