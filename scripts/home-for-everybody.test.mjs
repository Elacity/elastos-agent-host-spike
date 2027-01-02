// What Home and each app owe to everybody (docs/HOME_FOR_EVERYBODY.md), measured
// on the real pages: large words, words that can be read, a finger, a system
// with its own few colours, less motion, and what a screen reader is told.
import assert from "node:assert/strict";
import test, { after, before } from "node:test";
import { openAppPages } from "./lib/app-page-fixture.mjs";
import { APP_NAMES, openApp, openSealedApp } from "./lib/app-walk-pages.mjs";
import * as stage from "./lib/home-desk-stage.mjs";
import { still } from "./lib/keyboard-walk.mjs";
import { PLACES, edgeless, motions, outOfReach, paleWords, sameLooks, smallTargets, spokenFaults } from "./lib/page-checks.mjs";

let pages;
before(async () => { pages = await openAppPages(); });
after(() => Promise.all([pages?.close(), stage.endBrowser()]));

const FINGER = { hasTouch: true, isMobile: true };
// The widest clock of a day, so no hour of the run hides what has no room at another.
const LATE = new Date(2026, 8, 30, 22, 58);

async function open(name, { factor, theme, panel = true, at = LATE, ...options } = {}) {
  let opened;
  if (name === "desktop") {
    // The desktop itself in Home's page, with an app that Home draws in a window.
    const server = await stage.serve();
    server.home.state.layout = { taskbar: ["people", "library", "wallet", "system"], desktop: {}, desktopHidden: [], firstWishDue: false };
    // An icon below a window is reached by moving the window, so no window is judged by it.
    server.home.summary.desktop_objects.objects = [];
    if (theme) server.home.summary.appearance.theme = theme;
    opened = await stage.open(server, { viewport: { width: 1200, height: 800 }, ...options }, { at });
    opened.context.on("close", () => void server.close());
    await stage.until("the apps are there", async () => await opened.desk.locator(".taskbar-item").count() > 0);
    // A phone shows one thing at a time: here its Home screen, elsewhere a window and the Status panel.
    if (factor !== "phone") {
      await opened.dock("dock.app.people").click();
      await opened.window("people").getByRole("button", { name: "Message" }).waitFor();
      if (panel) {
        await opened.cell("bar.status").click();
        await opened.desk.locator('[data-panel="status"]').waitFor();
      }
    }
  } else {
    opened = name === "sealed" ? await openSealedApp(pages, undefined, options) : await openApp(pages, name, { factor, theme, ...options });
  }
  opened.page.setDefaultTimeout(8000);
  await still(opened.page);
  return opened;
}

/** The lines of `check` for every page that Home or the app consists of. */
async function found(name, options, check, argument) {
  const { context, page } = await open(name, options);
  const lines = [];
  // Panels that were never opened hold an empty frame.
  for (const frame of page.frames().filter((each) => each.url() !== "about:blank")) lines.push(...await frame.evaluate(check, argument));
  await context.close();
  return lines;
}

test("the clock of a phone has room at every hour, with twelve hours and with twenty-four", async () => {
  for (const [locale, said] of [["en-US", ["9:41 AM", "10:30 AM", "12:59 PM", "10:30 PM"]], ["en-GB", ["9:41", "10:30", "12:59", "22:30"]]]) {
    for (const [nth, [hour, minute]] of [[9, 41], [10, 30], [12, 59], [22, 30]].entries()) {
      for (const width of [320, 360]) {
        const { context, page } = await open("desktop", { viewport: { width, height: 640 }, factor: "phone", locale, at: new Date(2026, 8, 30, hour, minute) });
        const clock = await page.locator(".toolbar-clock").evaluate((node) => ({ right: node.getBoundingClientRect().right, said: node.querySelector(".toolbar-clock-time").textContent.replace(/\s/g, " ") }));
        const brand = await page.locator(".toolbar-brand").evaluate((node) => node.getBoundingClientRect().width);
        await context.close();
        assert.ok(brand >= 44, `the wordmark beside ${clock.said} is ${brand} wide, and a finger needs 44`);
        assert.equal(clock.said.replace(/^0/, ""), said[nth]);
        assert.ok(clock.right <= width, `${clock.said} ends at ${clock.right} of ${width}`);
      }
    }
  }
});

for (const name of [...APP_NAMES, "sealed", "desktop"]) {
  // The sealed app and the host page of Home have one look.
  const LOOKS = name === "sealed" ? [undefined] : ["dark", "light"];

  test(`${name}: with large words everything can still be reached and read`, async () => {
    // A laptop at 200 %, a phone held sideways, and the narrowest window at 320 px (WCAG 1.4.10).
    // A panel that is open lies over the window and the Dock until it is closed, and only its own places count then.
    const laptop = { viewport: { width: 704, height: 330 } }, open = (line) => name !== "desktop" || !line.startsWith("covered: ") || line.startsWith("covered: in the panel: ");
    assert.deepEqual(await found(name, { ...laptop, panel: false }, outOfReach, PLACES), [], "a laptop at 200 %");
    assert.deepEqual((await found(name, laptop, outOfReach, PLACES)).filter(open), [], "a laptop at 200 %, with a panel");
    if (name !== "desktop") assert.deepEqual(await found(name, { viewport: { width: 500, height: 260 } }, outOfReach, PLACES), [], "a small window at 200 %");
    assert.deepEqual(await found(name, { viewport: { width: 640, height: 360 }, factor: "phone" }, outOfReach, PLACES), [], "a phone held sideways");
    assert.deepEqual(await found(name, { viewport: { width: 320, height: 500 }, factor: "phone" }, outOfReach, PLACES), [], "a phone with large words");
    if (name === "desktop") assert.deepEqual(await found(name, { viewport: { width: 360, height: 640 }, factor: "phone" }, outOfReach, PLACES), [], "a phone");
  });

  test(`${name}: words can be read in both looks, and better for who asks for contrast`, async () => {
    for (const theme of LOOKS) {
      assert.deepEqual(await found(name, { theme }, paleWords, 4.5), [], theme);
      assert.deepEqual(await found(name, { theme, contrast: "more" }, paleWords, 7), [], `${theme}, more contrast`);
    }
  });

  test(`${name}: a finger meets every place, and so does a mouse in an unsteady hand`, async () => {
    // The three window buttons stay as small as they are for a mouse: File and Window in the bar do the same in words.
    assert.deepEqual((await found(name, {}, smallTargets, { places: PLACES, size: 24 })).filter((line) => !line.includes(".window-action-btn ")), [], "a mouse");
    assert.deepEqual(await found(name, { viewport: { width: 820, height: 1100 }, factor: "tablet", ...FINGER }, smallTargets, { places: PLACES, size: 44 }), [], "a tablet");
    assert.deepEqual(await found(name, { viewport: { width: 390, height: 780 }, factor: "phone", ...FINGER }, smallTargets, { places: PLACES, size: 44 }), [], "a phone");
  });

  test(`${name}: in the system's own few colours a person sees what is chosen and what can be pressed`, async () => {
    for (const colorScheme of ["dark", "light"]) {
      assert.deepEqual(await found(name, { forcedColors: "active", colorScheme }, sameLooks), [], colorScheme);
      assert.deepEqual(await found(name, { forcedColors: "active", colorScheme }, edgeless), [], colorScheme);
    }
  });

  test(`${name}: nothing moves for who asks for less motion`, async () => {
    assert.deepEqual(await found(name, { reducedMotion: "reduce" }, motions), []);
  });

  test(`${name}: a screen reader is told the names, the parts and the language`, async () => {
    assert.deepEqual(await found(name, {}, spokenFaults), []);
  });
}
