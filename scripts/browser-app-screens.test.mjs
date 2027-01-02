import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import test, { after, before } from "node:test";

import { createHome, rowOf, serve, soon } from "./lib/app-screen-fixture.mjs";
import { ADDRESS, lookAtBrowser, machineAddress } from "./lib/real-browser-website.mjs";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { SCREEN_PAGE } from "./lib/screen-page.mjs";

// The screens of the sealed Browser, drawn by Home's page at the sizes that
// people have. The app's own tests write them down
// (`the_drawn_screens_are_the_ones_of_the_app`), so this draws what the app says.
//   APP_SCREEN_SHOTS=<folder>  keeps a picture of each
const SCREENS = JSON.parse(await readFile(new URL("../capsules/browser/sealed/src/screens.json", import.meta.url), "utf8"));
const SIZES = { desk: { width: 1280, height: 800 }, narrow: { width: 760, height: 560 }, phone: { width: 375, height: 667 }, small: { width: 320, height: 568 } };

const asked = [];
let site, browser;
before(async () => {
  site = await serve(async ({ request, url, send, bodyOf }) => {
    if (url.pathname !== "/api/apps/browser/picture") return false;
    asked.push({ token: request.headers["x-elastos-home-token"], ...JSON.parse((await bodyOf(request)).toString()) });
    send(404, { why: "not_found", said: "This picture is over." });
    return true;
  });
  const { chromium } = await importProductSmokePlaywright();
  browser = await chromium.launch(productSmokeLaunchOptions({ headless: true }));
});
after(async () => {
  await browser?.close();
  await new Promise((done) => { site.server.closeAllConnections(); site.server.close(done); });
});

async function draw(t, name, size) {
  const home = createHome();
  const keep = (id, rows) => { if (home.rows[id]) home.rows[id] = { version: home.rows[id].version, rows: new Map(rows) }; };
  site.current.home = home;
  home.answersRows = false;
  home.present(SCREENS[name]);
  keep("tab-list", Array.from({ length: 20 }, (_, at) => [at, [home.revision, rowOf(`tab:${at}`, [`A website with quite a long name, number ${at}`, `site${at}.example`, at ? "" : "In front"], { icon: "globe", buttons: [{ id: "close", label: "Close this tab", icon: "close" }] })]]));
  keep("download-list", [[0, [home.revision, rowOf("download:1", ["Invoice 12.pdf", "1.3 MB", ""], { icon: "file", buttons: [
    { id: "device", label: "Save on this device", icon: "download" }, { id: "library", label: "Save in Library", icon: "folder" }, { id: "delete", label: "Delete", icon: "trash" },
  ] })]]]);
  const context = await browser.newContext({ viewport: SIZES[size], hasTouch: size !== "desk", isMobile: size === "phone" || size === "small" });
  t.after(() => context.close());
  const page = await context.newPage();
  const problems = [];
  page.on("pageerror", (error) => problems.push(String(error)));
  await page.goto(`${site.origin}${SCREEN_PAGE}?app=browser&run=r1&title=Browser#home_token=t1`);
  await page.waitForFunction(() => document.documentElement.dataset.screen === "shown");
  await page.waitForTimeout(150);
  if (process.env.APP_SCREEN_SHOTS) await page.screenshot({ path: join(process.env.APP_SCREEN_SHOTS, `browser-${name}-${size}.png`) });
  assert.deepEqual(problems, []);
  return { page, home };
}

for (const name of Object.keys(SCREENS)) {
  test(`${name}: everything is on the screen, has a name and can be reached`, async (t) => {
    for (const size of Object.keys(SIZES)) {
      const { page } = await draw(t, name, size);
      const seen = await page.evaluate(() => {
        const shown = (node) => node.checkVisibility?.({ visibilityProperty: true }) && node.getClientRects().length > 0;
        const top = document.querySelector("dialog[open]") || document;
        const controls = [...top.querySelectorAll("button, input, select, textarea, [role=combobox]")].filter(shown);
        const width = document.documentElement.clientWidth;
        const text = (node) => node.getAttribute("aria-label") || node.labels?.[0]?.textContent || node.textContent.trim() || node.title;
        return {
          nameless: controls.filter((node) => !text(node).trim()).map((node) => node.outerHTML.slice(0, 120)),
          outside: controls.filter((node) => {
            const box = node.getBoundingClientRect();
            // The strip of tabs goes on beyond the edge and moves.
            return box.width > 2 && (box.left < -1 || box.right > width + 1) && !node.closest("[role=tablist]");
          }).map((node) => `${text(node)} ${JSON.stringify(node.getBoundingClientRect())}`),
          wide: document.scrollingElement.scrollWidth > width + 1,
        };
      });
      assert.deepEqual(seen, { nameless: [], outside: [], wide: false }, `${name} at ${size}`);
    }
  });
}

test("the first press takes the whole address, so the next letters are a new one", async (t) => {
  for (const size of ["desk", "phone"]) {
    const { page } = await draw(t, "open", size);
    const address = page.getByRole("textbox", { name: "Website address" });
    const press = async () => {
      const { x, y, width, height } = await address.boundingBox();
      await (size === "desk" ? page.mouse.click(x + width * 0.6, y + height / 2) : page.touchscreen.tap(x + width * 0.6, y + height / 2));
    };
    assert.match(await address.inputValue(), /^https:/);
    await press();
    await page.keyboard.type("shop.example");
    assert.equal(await address.inputValue(), "shop.example", size);
    // A second press puts the mark where the person wants it.
    await press();
    await page.keyboard.type("s");
    assert.equal(await address.inputValue(), "shop.examples", size);
  }
});

test("the page of a website takes the room that the bar leaves", async (t) => {
  for (const size of Object.keys(SIZES)) {
    const { page } = await draw(t, "open", size);
    const box = async (selector) => page.locator(selector).first().boundingBox();
    const picture = await box(".s-service");
    const bar = await box(".s-toolbar");
    const { width, height } = SIZES[size];
    assert.ok(bar.height <= 72, `${size}: the bar is one line, not ${bar.height} px`);
    assert.ok(picture.width >= width - 2, `${size}: ${picture.width} of ${width}`);
    assert.ok(picture.height >= height - 190, `${size}: ${picture.height} of ${height}`);
    if (size === "phone" || size === "small") assert.ok(bar.y > picture.y, `${size}: the bar stands below the page`);
    else assert.ok(bar.y < picture.y, `${size}: the bar stands above the page`);
  }
});

test("on a phone the address has the whole bar while a person writes it, and its button sends it", async (t) => {
  for (const size of ["phone", "small"]) {
    const { page, home } = await draw(t, "open", size);
    const address = page.getByRole("textbox", { name: "Website address" });
    assert.equal(await page.getByRole("button", { name: "Open", exact: true }).isVisible(), false);
    await address.tap();
    await address.fill("ela.city");
    assert.equal(await page.getByRole("button", { name: "Back" }).isVisible(), false);
    const { width } = await address.boundingBox();
    assert.ok(width >= SIZES[size].width - 120, `${size}: ${width} px for the address`);
    await page.getByRole("button", { name: "Open", exact: true }).tap();
    await soon("the address reaches the app", () => home.of("form_sent").length === 1);
    assert.deepEqual(home.of("form_sent")[0][1], [{ id: "address", value: { text: "ela.city" } }]);
  }
});

test("the page is asked for by its name, with this window's launch, and a press reaches the app", async (t) => {
  asked.length = 0;
  const { page, home } = await draw(t, "open", "desk");
  assert.deepEqual(asked[0], { token: "t1", run: "r1", picture: "browser:0123", message: { type: "connect" } });
  await page.getByRole("tab", { name: "Shop" }).click();
  await page.getByRole("button", { name: "Load again" }).click();
  await page.getByRole("textbox", { name: "Website address" }).fill("ela.city");
  await page.keyboard.press("Enter");
  await soon("the address reaches the app", () => home.of("form_sent").length === 1);
  assert.deepEqual(home.of("page_shown")[0], ["tabs", "page-tab-2"]);
  assert.deepEqual(home.of("pressed"), ["reload"]);
  assert.deepEqual(home.of("form_sent")[0], ["address-form", [{ id: "address", value: { text: "ela.city" } }]]);
});

test("a choice that could not be read shows nothing as chosen, and the usual one can be taken", async (t) => {
  for (const size of ["desk", "phone"]) {
    const { page, home } = await draw(t, "choose-again", size);
    const settings = page.getByRole("dialog", { name: "Browser settings" });
    for (const label of ["Pages are shown by", "Pages go out through"]) {
      assert.equal((await settings.getByRole("combobox", { name: label }).innerText()).trim(), "Choose", `${size}: ${label}`);
    }
    await settings.getByRole("combobox", { name: "Pages go out through" }).click();
    await page.getByRole("option", { name: "This computer" }).click();
    await soon("the choice reaches the app", () => home.of("chosen").length === 1);
    assert.equal(home.of("chosen")[0][0], "way-out");
  }
});

test("the test of the real Browser finds the address, the picture and the words of these screens", async (t) => {
  const home = site.current.home = createHome();
  home.answersRows = false;
  home.present(SCREENS.asked);
  const context = await browser.newContext({ viewport: SIZES.desk });
  t.after(() => context.close());
  const page = await context.newPage();
  const machine = machineAddress(page);
  await page.goto(`${site.origin}${SCREEN_PAGE}?app=browser&run=r1&title=Browser#home_token=t1`);
  const waits = page.getByText("Waiting for your answer in Inbox", { exact: true });
  await waits.waitFor();
  home.present(SCREENS.unread);
  await waits.waitFor({ state: "hidden" });
  await soon("the word", async () => (await page.evaluate(lookAtBrowser)).said.startsWith("Your choice of display"));
  machine.from();
  home.present(SCREENS.open);
  await soon("the website", () => machine.told()?.title === "The News");
  assert.equal(machine.told().page, "browser:0123");
  await page.locator('#screen [data-id="picture"] video').waitFor({ state: "attached" });
  const seen = await page.evaluate(lookAtBrowser);
  assert.deepEqual([seen.address, seen.surface, seen.said], ["https://news.example/today", true, ""]);
  await page.locator(ADDRESS).fill("https://example.com/");
  await page.locator(ADDRESS).press("Enter");
  await soon("the address reaches the app", () => home.of("form_sent").length === 1);
  assert.deepEqual(home.of("form_sent")[0], ["address-form", [{ id: "address", value: { text: "https://example.com/" } }]]);
});
