import assert from "node:assert/strict";
import test, { after, before } from "node:test";
import { openAppPages, openBrowserPage } from "./lib/app-page-fixture.mjs";

let pages;
before(async () => { pages = await openAppPages(); });
after(() => pages?.close());

const focused = (page) => page.evaluate(() => document.activeElement?.id || "");

test("F6 leads from an open page to the address field, and Tab on to the rest of Browser", async () => {
  const { context, inputs, page } = await openBrowserPage(pages);
  await page.keyboard.press("F6");
  assert.equal(await focused(page), "browser-url");
  assert.equal(await page.evaluate(() => getSelection().toString()), "https://example.com/", "the address is ready to be replaced");
  assert.deepEqual(inputs, [], "the page is not told");
  await page.keyboard.press("Shift+Tab");
  assert.equal(await focused(page), "browser-refresh");
  await context.close();
});

test("the way out is shown and read out when the page takes the keyboard", async () => {
  const { context, page } = await openBrowserPage(pages);
  const hint = page.locator("#browser-keyboard-hint");
  assert.match(await hint.textContent(), /^Press F6 to go to the address field\./);
  assert.equal(await hint.isVisible(), true);
  for (const id of ["browser-render-panel", "browser-keyboard-capture"]) {
    assert.match(await page.locator(`#${id}`).getAttribute("aria-describedby"), /\bbrowser-keyboard-hint\b/, id);
  }
  await page.keyboard.press("F6");
  assert.equal(await hint.isVisible(), false, "it goes with the keyboard");
  await context.close();
});

test("an answer that arrives after F6 leaves the keyboard where the person took it", async () => {
  let release;
  const held = new Promise((resolve) => { release = resolve; });
  const { context, inputs, page } = await openBrowserPage(pages, { answerInput: () => held });
  const answered = page.waitForResponse((response) => response.url().endsWith("/input") && response.request().postData().includes("paste_text"));
  await page.keyboard.press("a");
  await page.keyboard.press("F6");
  assert.equal(await focused(page), "browser-url");
  release();
  await (await answered).finished();
  await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  assert.equal(await focused(page), "browser-url");
  assert.deepEqual(inputs, [{ type: "paste_text", text: "a", press: { code: "KeyA", shift: false, repeat: false } }]);
  await context.close();
});

test("Shift+Tab reaches the website as Shift+Tab, and Tab and Escape as themselves", async () => {
  const { context, inputs, page } = await openBrowserPage(pages);
  for (const key of ["Shift+Tab", "Tab", "Escape"]) {
    const sent = page.waitForResponse((response) => response.url().endsWith("/input") && !response.request().postData().includes("resize"));
    await page.keyboard.press(key);
    await sent;
  }
  assert.deepEqual(inputs, [
    { type: "key_combo", keysyms: [65505, 65289] },
    { type: "key", key: "Tab" },
    { type: "key", key: "Escape" },
  ]);
  await context.close();
});
