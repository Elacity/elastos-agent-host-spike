import assert from "node:assert/strict";
import test from "node:test";
import { startHome } from "./lib/home-desktop-fixture.mjs";

// A person chooses a window that lies on another Desktop. Every way to choose
// it shows it, so Close Window never closes something nobody sees.
test("a window on another Desktop comes to the person who chooses it", { timeout: 60000 }, async (t) => {
  const home = await startHome(t);
  const { page, desktop, dock, open, overview, textIn, windowOf, noErrors } = await home.visit();
  const seen = async (target, stage) => {
    await desktop.locator(`body${stage}:not(.stage-sliding) .window[data-target="${target}"].window-active`).waitFor();
    await windowOf(target).waitFor();
  };
  const first = '[data-active-stage="desktop"]';
  const second = `:not(.expose-active):not(${first})`;
  const goToSecond = async (space) => {
    await overview();
    await space().click();
    await desktop.locator('.mission-space-thumb[aria-selected="true"]:not([data-space-id="desktop"])').click();
    await desktop.locator(`body${second}`).waitFor();
    await windowOf("people").waitFor({ state: "hidden" });
    await desktop.locator("#toolbar-home").focus();
  };

  await (await open("people")).locator("textarea").fill("half written message");
  await goToSecond(() => desktop.locator(".mission-space-add"));
  await page.keyboard.press("Control+Space");
  await page.keyboard.type("People");
  await desktop.locator(".spotlight-item", { hasText: "Switch to window" }).click();
  await seen("people", first);

  await goToSecond(() => desktop.locator('.mission-space-thumb:not([data-space-id="desktop"])'));
  await open("system");
  await desktop.locator("#toolbar-home").focus();
  await page.keyboard.press("Control+`");
  await seen("people", first);

  await dock("system").click({ button: "right" });
  await desktop.locator('#desktop-context-menu [data-context-action^="focus-window:"]').click();
  await seen("system", second);
  assert.equal(await textIn("people"), "half written message");
  await noErrors();
});

// Its Desktop can be closed while a window fills the screen.
test("a window whose Desktop was closed meanwhile comes back from fullscreen", { timeout: 60000 }, async (t) => {
  const home = await startHome(t);
  const { page, desktop, open, press, overview, textIn, windowOf, noErrors } = await home.visit();
  const second = '.mission-space-thumb[data-space-id^="desk-"]';
  await overview();
  await desktop.locator(".mission-space-add").click();
  await desktop.locator(second).click();
  await desktop.locator('body:not(.expose-active):not([data-active-stage="desktop"])').waitFor();
  await (await open("people")).locator("textarea").fill("half written message");
  await press("people", "maximize");
  await desktop.locator('body[data-stage-kind="fullscreen"]').waitFor();

  await overview();
  await desktop.locator(second).hover();
  await desktop.locator(`${second} .mission-space-close`).click();
  await desktop.locator(second).waitFor({ state: "detached" });
  await desktop.locator('.mission-space-thumb:not([data-space-id="desktop"])').click();
  await desktop.locator('body[data-stage-kind="fullscreen"]:not(.expose-active)').waitFor();
  await desktop.locator("#toolbar-home").focus();
  await page.keyboard.press("Escape");
  await desktop.locator('body[data-active-stage="desktop"]').waitFor();
  await windowOf("people").waitFor();
  assert.equal(await textIn("people"), "half written message");
  await noErrors();
});
