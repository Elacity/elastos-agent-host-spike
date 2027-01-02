// KIT-2 uses one launcher window for both refusals and the next successful start.
import assert from "node:assert/strict";
import { readFile, unlink, writeFile } from "node:fs/promises";
import { closeWindows, pressIcon, smallScreen } from "./lib/home-place.mjs";
import { inInstalledHome, wait } from "./lib/installed-home-browser.mjs";

await inInstalledHome("app-parts", async ({ page, shell, step, shot }) => {
  const [installed, original] = process.argv.slice(3);
  const window = shell.locator('section.window[data-target="parts-demo"]');
  const error = window.locator(".desk-note");
  const panel = smallScreen(shell, "parts-demo");
  async function open() {
    // Each opening is a window of its own. Two presses in one moment would be one.
    await closeWindows(shell, wait);
    await page.waitForTimeout(400);
    const [reply] = await Promise.all([
      page.waitForResponse((response) => new URL(response.url()).pathname === "/api/apps/home/launch"
        && response.request().postDataJSON()?.target === "parts-demo", wait),
      pressIcon(shell, "parts-demo", wait),
    ]);
    assert.equal(reply.status(), 200);
    return reply.json();
  }

  for (const [state, why] of [["changed", "was changed after the app was signed"], ["missing", "is missing"]]) {
    step(`read why the ${state} part stopped the app`);
    if (state === "missing") await unlink(installed);
    const answer = await open();
    const words = `The app's part "greeting" ${why}.`;
    assert.equal(answer.launch_status, "part_refused");
    assert.equal(answer.launch_detail, words);
    assert.ok(!answer.capsule_id);
    await error.filter({ hasText: words }).waitFor(wait);
    assert.ok((await error.innerText()).includes(words));
    assert.equal(await panel.isVisible(), false);
    await shot(state);
  }

  step("open the repaired app from the same launcher and use its part");
  await writeFile(installed, await readFile(original));
  const opened = await open();
  assert.equal(opened.launch_status, "launched");
  assert.ok(opened.capsule_id);
  await panel.getByText("The part read: hello", { exact: true }).waitFor(wait);
  assert.equal(await panel.evaluate((node) => node.dataset.opening || node.dataset.app), opened.opening || opened.capsule_id);
  await error.waitFor({ state: "detached", ...wait });
  await panel.getByLabel("Send words to the part").fill("after the repair", wait);
  await panel.getByRole("button", { name: "Send", exact: true }).click(wait);
  await panel.getByText("The part read: after the repair", { exact: true }).waitFor(wait);
  await shot("repaired");
  console.log("PASS Home named the changed and missing part and opened the repaired app.");
});
