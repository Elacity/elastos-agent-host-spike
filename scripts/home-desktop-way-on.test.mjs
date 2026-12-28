import assert from "node:assert/strict";
import test from "node:test";
import { startHome } from "./lib/home-desktop-fixture.mjs";

// Whatever a person hides, closes or leaves on the desktop, the bar, the Dock
// and what they were writing stay theirs.

/** People as Home draws it: in its panel, with a field that holds what a person writes. */
const PANEL = { revision: 1, nodes: [
  { kind: "heading", level: 1, spans: [{ style: "plain", text: "People" }] },
  { kind: "composer", action: "note", spans: [{ style: "plain", text: "Write a note" }], disabled: false },
] };
async function homeWithPanel(t) {
  const home = await startHome(t, { launch: async (target) => target === "people"
    ? [200, { target, title: "People", attach_kind: "component", capsule_id: "people-app", launch_status: "launched", opening: "one", route: "" }]
    : null });
  home.panel = PANEL;
  return home;
}

async function fillScreen({ open, press, desktop }, target) {
  await open(target);
  await press(target, "maximize");
  await desktop.locator('body[data-stage-kind="fullscreen"]:not(.stage-sliding)').waitFor();
}

test("hiding an app that fills the screen brings back the bar, the Dock and the desktop", { timeout: 90000 }, async (t) => {
  const home = await startHome(t);
  const visit = await home.visit();
  const { page, desktop, dock, open, windowOf, noErrors } = visit;
  const back = async (what) => {
    await desktop.locator('body[data-stage-kind="desktop"]').waitFor({ timeout: 5000 }).catch(() => assert.fail(`${what}: an empty screen`));
    await dock("library").waitFor();
  };
  // The Dock goes down with the bar. It comes up when the pointer reaches the lower edge.
  const reachDock = async () => {
    const lies = async (there) => {
      for (let last = NaN, looks = 0; ; ) {
        assert.ok(looks++ < 50, `the Dock ${there ? "comes up" : "goes down"}`);
        const { y } = await dock("system").boundingBox();
        if (y === last && y < 890 === there) return;
        last = y;
        await page.waitForTimeout(100);
      }
    };
    await page.mouse.move(700, 400);
    await lies(false);
    await page.mouse.move(700, 898);
    await lies(true);
  };

  await fillScreen(visit, "system");
  await reachDock();
  await dock("system").click();
  await back("its own icon in the Dock");

  // Home takes a second press on the same icon only after a moment.
  await page.waitForTimeout(700);
  await dock("system").click();
  await windowOf("system").waitFor();
  await visit.press("system", "maximize");
  await desktop.locator('body[data-stage-kind="fullscreen"]').waitFor();
  await reachDock();
  await dock("system").click({ button: "right" });
  await desktop.locator('#desktop-context-menu [data-context-action="hide-all-windows"]').click();
  await back("Hide All Windows");
  await noErrors();
});

test("Show desktop leaves no menus of a hidden app in the bar", { timeout: 60000 }, async (t) => {
  const home = await startHome(t);
  const visit = await home.visit();
  const { desktop, dock, open, textIn, windowOf, noErrors } = visit;
  await (await open("people")).locator("textarea").fill("half written message");
  assert.equal(await desktop.locator("#toolbar-active-title").textContent(), "People");
  await desktop.locator("#toolbar-home").click();
  await desktop.locator("#identity-menu-show-desktop").click();
  await windowOf("people").waitFor({ state: "hidden" });
  assert.equal(await desktop.locator("#toolbar-active-title").textContent(), "Home");
  assert.equal(await desktop.locator("#toolbar-menubar button").count(), 0, "nothing there closes a window that nobody sees");

  await dock("people").click();
  await windowOf("people").waitFor();
  assert.equal(await textIn("people"), "half written message");
  await noErrors();
});

test("Escape closes what lies on top, and only that", { timeout: 90000 }, async (t) => {
  const home = await homeWithPanel(t);
  const visit = await home.visit();
  const { page, desktop, dock, noErrors } = visit;
  const panel = page.locator("#home-v2-frame");

  // Over Home's panel: the notifications, and the menu of an icon.
  await dock("people").click();
  await panel.locator("textarea").fill("a long note");
  const center = desktop.locator("#notification-center");
  await desktop.locator("#clock").click();
  await center.waitFor();
  await page.keyboard.press("Escape");
  await center.waitFor({ state: "hidden" });
  await page.waitForTimeout(300);
  assert.equal(await panel.isVisible(), true, "the panel below stays");
  assert.equal(await panel.locator("textarea").inputValue(), "a long note");
  await dock("system").click({ button: "right" });
  await desktop.locator("#desktop-context-menu").waitFor();
  await page.keyboard.press("Escape");
  await desktop.locator("#desktop-context-menu").waitFor({ state: "hidden" });
  await page.waitForTimeout(300);
  assert.equal(await panel.isVisible(), true, "the panel below stays");
  assert.equal(await panel.locator("textarea").inputValue(), "a long note");
  await panel.getByRole("button", { name: "Close" }).click();

  // Over an app that fills the screen.
  await fillScreen(visit, "system");
  await page.mouse.move(700, 300);
  await page.mouse.move(700, 2);
  await desktop.locator("#toolbar-home").click();
  await desktop.locator("#identity-menu-about").click();
  await desktop.locator("#about-overlay").waitFor();
  await page.keyboard.press("Escape");
  await desktop.locator("#about-overlay").waitFor({ state: "hidden", timeout: 3000 });
  assert.equal(await desktop.locator("body").getAttribute("data-stage-kind"), "fullscreen");
  await page.keyboard.press("Escape");
  await desktop.locator('body[data-stage-kind="desktop"]').waitFor();

  // Home's panel stays open over such an app too: first the notifications close, then the panel, then the app.
  await visit.press("system", "maximize");
  await desktop.locator('body[data-stage-kind="fullscreen"]:not(.stage-sliding)').waitFor();
  await desktop.locator("#clock").focus();
  await page.keyboard.press("Control+ArrowLeft");
  await desktop.locator('body[data-stage-kind="desktop"]:not(.stage-sliding)').waitFor();
  await dock("people").click();
  await panel.locator("textarea").fill("a long note");
  await desktop.locator("#clock").focus();
  await page.keyboard.press("Control+ArrowRight");
  await desktop.locator('body[data-stage-kind="fullscreen"]:not(.stage-sliding)').waitFor();
  await page.mouse.move(700, 300);
  await page.mouse.move(700, 2);
  await desktop.locator("#clock").click();
  await center.waitFor();
  await page.keyboard.press("Escape");
  await center.waitFor({ state: "hidden", timeout: 3000 });
  assert.equal(await panel.locator("textarea").inputValue(), "a long note");
  assert.equal(await panel.isVisible(), true, "the panel stays over an app that fills the screen");
  // Half a word from Home about its panel says nothing.
  await page.evaluate(() => document.querySelector("#active-shell-frame").contentWindow.postMessage({ type: "home:gui-command", command: "covered" }, "*"));
  await page.keyboard.press("Escape");
  await panel.waitFor({ state: "hidden" });
  assert.equal(await desktop.locator("body").getAttribute("data-stage-kind"), "fullscreen");
  // Home has said that its panel is gone. Until then a quick Escape would pass, a later one not.
  await desktop.locator("#home-panel-open[hidden]").waitFor({ state: "attached", timeout: 3000 });
  await page.keyboard.press("Escape");
  await desktop.locator('body[data-stage-kind="desktop"]').waitFor();
  await noErrors();
});

test("Back on a phone closes the app in Home's panel, never Home", { timeout: 90000 }, async (t) => {
  const home = await homeWithPanel(t);
  const { page, desktop, dock, open, windowOf, noErrors } = await home.visit({ viewport: { width: 390, height: 844 }, phone: true });
  const panel = page.locator("#home-v2-frame");
  const place = page.url();
  await page.waitForTimeout(700);
  await dock("people").tap();
  await panel.locator("textarea").fill("a long note");
  await page.waitForTimeout(300);
  await page.goBack({ timeout: 5000 }).catch(() => {});
  assert.equal(page.url(), place, "Home is still there");
  await panel.waitFor({ state: "hidden" });

  // Over a window: the panel first, then the window.
  await open("system");
  await page.evaluate(() => new Promise((done) => requestAnimationFrame(done)));
  await desktop.evaluate(() => globalThis.document.querySelector("#taskbar-targets .taskbar-item[data-target='people']").click());
  await panel.locator("textarea").waitFor();
  await page.waitForTimeout(300);
  await page.goBack({ timeout: 5000 }).catch(() => {});
  await panel.waitFor({ state: "hidden" });
  assert.equal(await windowOf("system").isVisible(), true);
  await page.goBack({ timeout: 5000 }).catch(() => {});
  await windowOf("system").waitFor({ state: "hidden" });
  assert.equal(page.url(), place);
  await noErrors();
});
