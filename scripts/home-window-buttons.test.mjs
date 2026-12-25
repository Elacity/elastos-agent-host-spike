// Close, Minimize and Fullscreen on Home's windows: the product's own markup,
// styles and size class in a real browser.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test, { after, before } from "node:test";
import { openAppPages } from "./lib/app-page-fixture.mjs";

const template = readFileSync(new URL("../capsules/home-gui/browser/home-gui-template.html", import.meta.url), "utf8");
const markup = template.split('<template id="window-template">')[1].split("</template>")[0]
  .replace('class="window"', 'class="window window-active"');

let pages;
before(async () => { pages = await openAppPages(); });
after(() => pages?.close());

// One window on an otherwise empty Home. Reads each button's sign and the area
// around its middle in which a press meets that button and no other.
async function readButtons({ width, height, touch, chrome = "", windowWidth = 640 }) {
  const context = await pages.browser.newContext({ viewport: { width, height }, hasTouch: touch, isMobile: touch });
  const page = await context.newPage();
  await page.route("**/apps/home-gui/fixture", (route) => route.fulfill({ contentType: "text/html", body: `<!doctype html>
    <meta name="viewport" content="width=device-width, initial-scale=1">
    <link rel="stylesheet" href="elastos-ui.css"><link rel="stylesheet" href="style.css"><body>${markup}</body>` }));
  await page.goto(`${pages.origin}/apps/home-gui/fixture`);
  const seen = await page.evaluate(async ({ chromeClass, wide }) => {
    const { syncFormFactor } = await import("/apps/home-gui/shell-form-factor.js");
    syncFormFactor();
    const node = document.querySelector(".window");
    if (chromeClass) node.classList.add(chromeClass);
    node.querySelector(".window-head-title").textContent = "A window with a rather long title";
    Object.assign(node.style, { position: "fixed", left: "20px", top: "60px", width: `${wide}px`, height: "480px" });
    const buttons = [...node.querySelectorAll(".window-action-btn")].map((button) => {
      const { left, right, top, bottom } = button.getBoundingClientRect();
      const x = (left + right) / 2, y = (top + bottom) / 2;
      const mine = (dx, dy) => document.elementFromPoint(x + dx, y + dy)?.closest(".window-action-btn") === button;
      const reach = (dx, dy) => { let far = 0; while (far < 60 && mine(dx * (far + 0.5), dy * (far + 0.5))) far += 0.5; return far; };
      return {
        name: button.getAttribute("aria-label"),
        sign: Number(getComputedStyle(button.querySelector("img")).opacity) * Number(getComputedStyle(button).opacity),
        wide: reach(-1, 0) + reach(1, 0), high: reach(0, -1) + reach(0, 1),
      };
    });
    const box = (selector) => node.querySelector(selector).getBoundingClientRect();
    return { buttons, headBottom: box(".window-head").bottom, bodyTop: box(".window-body").top,
      bodyBottom: box(".window-body").bottom, bottom: node.getBoundingClientRect().bottom, title: box(".window-head-title").width };
  }, { chromeClass: chrome, wide: windowWidth });
  await context.close();
  return seen;
}

const NAMES = ["Close", "Minimize", "Enter Fullscreen"];

test("the window buttons show their signs without a mouse over them", async () => {
  for (const device of [{ width: 1440, height: 900, touch: false }, { width: 820, height: 1180, touch: true }]) {
    const { buttons } = await readButtons(device);
    assert.deepEqual(buttons.map(({ name }) => name), NAMES);
    for (const { name, sign } of buttons) assert.ok(sign >= 0.8, `${name} at ${device.width} px: ${sign}`);
  }
});

test("on a touch screen each window button takes a finger, whatever the window looks like", async () => {
  for (const screen of [{ width: 820, height: 1180 }, { width: 1180, height: 820 }]) {
    for (const chrome of ["", "window-chrome-continuous", "window-chrome-unified-sidebar"]) {
      const seen = await readButtons({ ...screen, touch: true, chrome });
      for (const { name, wide, high } of seen.buttons) {
        // One pixel for the rounding at both edges.
        assert.ok(wide >= 43 && high >= 43, `${name} at ${screen.width} px ${chrome}: ${wide} x ${high}`);
      }
      assert.ok(Math.abs(seen.bodyBottom - seen.bottom) <= 2, `the app ends with its window ${chrome}`);
      if (chrome !== "window-chrome-unified-sidebar") assert.ok(Math.abs(seen.headBottom - seen.bodyTop) <= 1.5, "the app begins below the title bar");
    }
  }
  const small = await readButtons({ width: 820, height: 1180, touch: true, windowWidth: 360 });
  assert.ok(small.title >= 60, `a small window still shows its name: ${small.title}`);
});

test("with a mouse the title bar keeps its size", async () => {
  const { buttons, bodyTop } = await readButtons({ width: 1440, height: 900, touch: false });
  assert.equal(bodyTop, 60 + 37);
  for (const { wide } of buttons) assert.ok(wide <= 13);
});
