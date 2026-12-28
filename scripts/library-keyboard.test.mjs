import assert from "node:assert/strict";
import test, { after, before } from "node:test";
import { LIBRARY_DOCUMENTS, openAppPages, openLibraryPage } from "./lib/app-page-fixture.mjs";

let pages;
before(async () => { pages = await openAppPages(); });
after(() => pages?.close());

const opened = (calls, name) => calls.filter((call) => call === `list ${LIBRARY_DOCUMENTS}/${name}`).length;
const focusedName = (page) => page.evaluate(() => document.activeElement?.closest(".item")?.querySelector(".item-name")?.textContent || "");
const selectedNames = (page) => page.locator('.item[data-selected="true"] .item-name').allTextContents();

async function tabTo(page, name) {
  for (let presses = 0; presses < 60; presses += 1) {
    await page.keyboard.press("Tab");
    if (await focusedName(page) === name) return;
  }
  assert.fail(`Tab never reached ${name}`);
}

test("Tab to a folder and Enter opens it, once", async () => {
  const { calls, context, page } = await openLibraryPage(pages);
  await tabTo(page, "Beta Folder");
  assert.equal(opened(calls, "Beta Folder"), 0);
  await page.keyboard.press("Enter");
  await page.locator(".crumb-current").filter({ hasText: "Beta Folder" }).waitFor({ timeout: 5000 });
  // Its name stands there before Home has been asked for it.
  await page.getByText("Bring in your photos and files").waitFor({ timeout: 5000 });
  assert.equal(opened(calls, "Beta Folder"), 1);
  await context.close();
});

test("Space selects the item that has the keyboard, and each item says whether it is selected", async () => {
  const { context, page, item } = await openLibraryPage(pages);
  const said = () => page.getByRole("listbox", { name: "Items" }).getByRole("option", { selected: true }).locator(".item-name").allTextContents();
  await item("Alpha.txt").focus();
  await page.keyboard.press("Space");
  assert.deepEqual(await said(), ["Alpha.txt"]);
  assert.equal(await page.locator("#footer-left").textContent(), "1 selected · 3 items");
  await item("Gamma.txt").focus();
  await page.keyboard.press("Space");
  assert.deepEqual(await said(), ["Gamma.txt"]);
  assert.equal(await page.getByRole("option", { selected: false }).count(), 2);

  // The name field of a rename stands in no list entry: a screen reader has to reach it.
  await page.keyboard.press("F2");
  await page.locator(".rename-input").waitFor();
  assert.equal(await page.locator('[role="option"] .rename-input').count(), 0);
  await page.keyboard.press("Escape");
  await page.locator(".rename-input").waitFor({ state: "detached" });
  assert.equal(await page.getByRole("option").count(), 3);
  await context.close();
});

test("Enter opens the item that has the keyboard, not one selected elsewhere, and leaves a chosen group as it is", async () => {
  const { calls, context, page, item } = await openLibraryPage(pages);
  const extend = { modifiers: [process.platform === "darwin" ? "Meta" : "Control"] };
  const folder = item("Beta Folder");
  // Taking the last item out of a group: Enter opens what is still chosen.
  await folder.click();
  await item("Alpha.txt").click(extend);
  await item("Alpha.txt").click(extend);
  assert.deepEqual(await selectedNames(page), ["Beta Folder"]);
  await page.keyboard.press("Enter");
  await page.locator(".crumb-current").filter({ hasText: "Beta Folder" }).waitFor({ timeout: 5000 });
  await page.getByText("Bring in your photos and files").waitFor({ timeout: 5000 });
  assert.equal(opened(calls, "Beta Folder"), 1);

  await page.locator("#back-button").click();
  await item("Alpha.txt").click();
  await folder.focus();
  await page.keyboard.press("Enter");
  await page.locator(".crumb-current").filter({ hasText: "Beta Folder" }).waitFor({ timeout: 5000 });
  assert.equal(calls.filter((call) => call.startsWith("read ")).length, 0, "the file selected before stays closed");
  await context.close();
});

test("a menu takes the keyboard, and Escape gives it back", async () => {
  const { context, page, item } = await openLibraryPage(pages);
  const inMenu = () => page.evaluate(() => document.querySelector("#context-menu").contains(document.activeElement));

  await page.locator("#more-button").focus();
  await page.keyboard.press("Enter");
  assert.equal(await inMenu(), true, "More takes the keyboard");
  await page.keyboard.press("Tab");
  assert.equal(await page.evaluate(() => document.activeElement.classList.contains("menu-item")), true, "one Tab stands on the first entry");
  await page.keyboard.press("Escape");
  assert.equal(await page.locator("#context-menu").isVisible(), false);
  assert.equal(await page.evaluate(() => document.activeElement.id), "more-button");

  await item("Alpha.txt").focus();
  await page.keyboard.press("Space");
  await page.keyboard.press("Shift+F10");
  assert.equal(await inMenu(), true, "an item's menu takes the keyboard");
  assert.equal(await page.locator("#context-menu .menu-item").first().textContent(), "Open");
  await page.keyboard.press("Escape");
  assert.equal(await focusedName(page), "Alpha.txt");
  await context.close();
});
