// The app panel with Home's own stylesheet and renderer, at a desktop and two
// phone sizes: every kind of block, by the rules of docs/HOME_MOBILE.md.
//   HOME_FRAME_LAYOUT_ENGINES=chromium  tries one engine; the default is both
//   HOME_FRAME_LAYOUT_SHOTS=<folder>    keeps a picture of each size
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";

const read = (name) => readFileSync(new URL(`../capsules/home/browser/${name}`, import.meta.url), "utf8");
const css = read("style.css");
const renderer = read("home-frame.js");
const text = (value) => [{ style: "plain", text: value }];
const long = "A long sentence that has to wrap on a phone. ".repeat(4);
const wide = Array.from({ length: 8 }, (_, column) => `Column ${column + 1}`);
const PIXEL = "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7";

const nodes = [
  { kind: "heading", level: 1, spans: text("A heading with quite a few words in it") },
  { kind: "paragraph", spans: text(long + "averyveryverylongwordwithoutanyspace".repeat(4)) },
  { kind: "code", text: "let answer = 42; // " + "x".repeat(200) },
  { kind: "quote", paragraphs: [text("A quote.")] },
  { kind: "list", ordered: false, items: [{ spans: text("One") }, { spans: text(long) }] },
  { kind: "rule" },
  { kind: "table", headers: wide, rows: [wide.map((_, column) => `Cell ${column}`)] },
  { kind: "card", title: "Card", body: long },
  { kind: "status_badge", label: "Build", state: "ready" },
  { kind: "image", resource: "g1", alt: "A picture" },
  { kind: "button", action: "press", spans: text("Press"), disabled: false },
  { kind: "toggle", action: "alerts", spans: text("Alerts"), checked: false, disabled: false },
  { kind: "select", action: "mode", spans: text("Mode"), options: ["quiet", "loud"], selected: "quiet", disabled: false },
  { kind: "tabs", tabs: [
    { spans: text("First"), content: text(long), action: "first", disabled: false },
    { spans: text("Second"), content: text("Two"), action: "second", disabled: false },
  ] },
  { kind: "modal-confirm", action: "remove", spans: text("Remove"), prompt: text("Remove this note? " + long), disabled: false },
  { kind: "composer", action: "note", spans: text("Write a note"), disabled: false },
];

/** What a person meets in the panel, measured in the page. */
function measure() {
  const panel = document.querySelector("#home-v2-frame");
  const seen = (element) => element.checkVisibility() && element.getBoundingClientRect().width > 0;
  const name = (element) => `${element.tagName.toLowerCase()} "${(element.textContent || "").trim().slice(0, 20)}"`;
  const box = (element) => {
    const { left, top, right, bottom, width, height } = element.getBoundingClientRect();
    return { left, top, right, bottom, width, height };
  };
  // The label is what a finger meets for a checkbox.
  const controls = [...panel.querySelectorAll("button, select, textarea, input")].filter(seen)
    .map((element) => (element.type === "checkbox" ? element.closest("label") : element));
  const texts = [];
  for (const walker = document.createTreeWalker(panel, NodeFilter.SHOW_TEXT); walker.nextNode();) {
    const { parentElement: parent, data } = walker.currentNode;
    if (data.trim() && seen(parent)) texts.push([name(parent), parseFloat(getComputedStyle(parent).fontSize)]);
  }
  return {
    panel: { ...box(panel), scroll: panel.scrollWidth, client: panel.clientWidth },
    page: document.documentElement.scrollWidth - document.documentElement.clientWidth,
    controls: controls.map((element) => [name(element), box(element)]),
    texts,
    fields: [...panel.querySelectorAll("textarea, select")].map((element) => parseFloat(getComputedStyle(element).fontSize)),
    heading: (() => {
      const range = document.createRange();
      range.selectNodeContents(panel.querySelector(":scope > h2"));
      return box(range);
    })(),
    close: box(panel.querySelector('[data-frame-part="close"]')),
    kinds: ["h2", "p", "pre", "blockquote", "li", "hr", "table", "article", "strong", "img", "textarea", "select",
      '[type="checkbox"]', '[role="tab"]', "dialog"].filter((kind) => !panel.querySelector(kind)),
  };
}

async function check(engine, engineName, { label, width, height, phone }) {
  const context = await engine.newContext({ viewport: { width, height }, hasTouch: phone,
    ...(phone && engineName === "chromium" ? { isMobile: true } : {}) });
  try {
    const page = await context.newPage();
    const errors = [];
    page.on("pageerror", (error) => errors.push(String(error)));
    await page.setContent(`<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1">
      <style>${css}</style><body><div class="home-host-shell"><section id="home-v2-frame" role="region"
      data-app="an-app-with-a-name-that-is-long-enough-to-meet-the-close-button">
      <button type="button" data-frame-part="close">Close</button></section></div>`);
    await page.addScriptTag({ type: "module", content: `${renderer}
      const picture = URL.createObjectURL(await (await fetch("${PIXEL}")).blob());
      paintFrame(document.querySelector("#home-v2-frame"), { revision: 1, nodes: ${JSON.stringify(nodes)} },
        () => picture, async () => ({ handled: true }), () => true, async () => {}, async () => {});
      window.ready = true;` });
    await page.waitForFunction(() => window.ready);
    if (process.env.HOME_FRAME_LAYOUT_SHOTS) {
      await page.locator("#home-v2-frame").evaluate((panel) => { panel.style.maxHeight = "none"; });
      await page.locator("#home-v2-frame").screenshot({ path: join(process.env.HOME_FRAME_LAYOUT_SHOTS, `${engineName}-${label}.png`) });
      await page.locator("#home-v2-frame").evaluate((panel) => { panel.style.maxHeight = ""; });
    }
    const seen = await page.evaluate(measure);
    const at = `${engineName} ${label}`;
    assert.deepEqual(errors, [], at);
    assert.deepEqual(seen.kinds, [], `${at}: kinds that were not drawn`);
    assert.ok(seen.page <= 0 && seen.panel.scroll <= seen.panel.client, `${at}: the panel is wider than its screen`);
    assert.ok(seen.panel.left >= 0 && seen.panel.right <= width && seen.panel.bottom <= height, `${at}: the panel leaves the screen`);
    for (const [name, size] of seen.texts) assert.ok(size >= 12, `${at}: ${name} has ${size}px text`);
    assert.ok(seen.heading.right <= seen.close.left || seen.heading.top >= seen.close.bottom, `${at}: Close lies on the heading`);
    if (phone) {
      for (const [name, { width: w, height: h }] of seen.controls) {
        assert.ok(w >= 44 && h >= 44, `${at}: ${name} is ${w.toFixed(1)} by ${h.toFixed(1)}`);
      }
      for (const size of seen.fields) assert.ok(size >= 16, `${at}: a field has ${size}px text, so the phone zooms in`);
    }
    // A table that is wider than the screen scrolls in its own region. Eight columns need 768 px, so they
    // fit a phone held sideways; there the rule above, that nothing is wider than the panel, says enough.
    const region = page.getByRole("region", { name: "Table (scroll if needed)" });
    const table = await region.evaluate((element) => [element.scrollWidth, element.clientWidth]);
    assert.ok(table[0] > table[1] || width > 768, `${at}: the wide table does not scroll in its region: ${table}`);

    // The question of a confirmation fits, in Home's dark colours.
    await page.getByRole("button", { name: "Remove" }).click();
    const dialog = await page.locator("#home-v2-frame dialog").evaluate((element) => {
      const { left, top, right, bottom } = element.getBoundingClientRect();
      const [red, green, blue] = getComputedStyle(element).backgroundColor.match(/[\d.]+/g).map(Number);
      return { left, top, right, bottom, light: Math.max(red, green, blue) };
    });
    assert.ok(dialog.left >= 0 && dialog.top >= 0 && dialog.right <= width && dialog.bottom <= height, `${at}: the question leaves the screen`);
    assert.ok(dialog.light < 80, `${at}: the question is not dark`);
    await page.getByRole("button", { name: "Cancel" }).click();

    // The keyboard takes the lower part of the screen; the field stays above it.
    const keyboard = Math.round(height * 0.45);
    await page.getByRole("textbox", { name: "Write a note" }).focus();
    const above = await page.evaluate((inset) => {
      document.documentElement.style.setProperty("--home-keyboard-inset", `${inset}px`);
      const field = document.querySelector("#home-v2-frame textarea");
      field.scrollIntoView({ block: "nearest" });
      const { top, bottom } = field.getBoundingClientRect();
      return { top, bottom, panel: document.querySelector("#home-v2-frame").getBoundingClientRect().bottom };
    }, keyboard);
    assert.ok(above.top >= 0 && above.bottom <= height - keyboard && above.panel <= height - keyboard,
      `${at}: the keyboard covers the field: ${JSON.stringify(above)}`);
  } finally {
    await context.close();
  }
}

const playwright = await importProductSmokePlaywright();
for (const engineName of (process.env.HOME_FRAME_LAYOUT_ENGINES || "chromium,webkit").split(",")) {
  const browser = await playwright[engineName].launch(engineName === "chromium" ? productSmokeLaunchOptions() : {});
  try {
    await check(browser, engineName, { label: "desktop", width: 1440, height: 900, phone: false });
    await check(browser, engineName, { label: "phone", width: 390, height: 844, phone: true });
    await check(browser, engineName, { label: "phone-sideways", width: 844, height: 390, phone: true });
  } finally {
    await browser.close();
  }
  console.log(`app panel layout PASS in ${engineName}`);
}
