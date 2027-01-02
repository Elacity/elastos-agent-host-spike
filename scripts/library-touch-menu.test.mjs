import assert from "node:assert/strict";
import test, { after, before } from "node:test";
import { LIBRARY_DOCUMENTS, openAppPages, openLibraryPage } from "./lib/app-page-fixture.mjs";

let pages;
before(async () => { pages = await openAppPages(); });
after(() => pages?.close());

const entries = (page) => page.locator("#context-menu:not(.hidden) > .menu-entry > .menu-item .menu-item-label").allTextContents();
const FOLDER = ["Sort By", "View", "Refresh", "Show Hidden", "New", "Upload Here", "What you share"];

test("after a touch on a file, More starts with what can be done with it", async () => {
  const { context, page, item } = await openLibraryPage(pages, { viewport: { width: 390, height: 700 }, hasTouch: true, isMobile: true });
  await page.locator("#more-button").tap();
  assert.deepEqual(await entries(page), [...FOLDER, "Properties"], "nothing is chosen yet");
  await page.locator("#footer-left").tap();
  await item("Alpha.txt").tap();
  await page.locator("#more-button").tap();
  const shown = await entries(page);
  for (const label of ["Open", "Download", "Delete", "Rename", "Cut", "Copy", "Share with contacts"]) {
    assert.ok(shown.indexOf(label) >= 0 && shown.indexOf(label) < shown.indexOf("Sort By"), `${label} stands before the folder's entries: ${shown.join(", ")}`);
  }
  assert.deepEqual(shown.slice(shown.indexOf("Sort By")), [...FOLDER, "Folder Properties"], "the folder's entries stay");
  const asked = page.waitForRequest((request) => request.url().endsWith("/api/provider/object/trash"));
  await page.locator("#context-menu .menu-item[title='Delete']").tap();
  assert.equal((await asked).postDataJSON().uri, `${LIBRARY_DOCUMENTS}/Alpha.txt`);
  await context.close();
});

test("every entry of More can be reached on a phone held sideways", async () => {
  const { context, page, item } = await openLibraryPage(pages, { viewport: { width: 844, height: 340 }, hasTouch: true, isMobile: true });
  await item("Alpha.txt").tap();
  await page.locator("#more-button").tap();
  const outside = () => page.locator("#context-menu .menu-item:visible").evaluateAll((buttons) => buttons.filter((button) => {
    button.scrollIntoView({ block: "nearest" });
    const { left, right, top, bottom } = button.getBoundingClientRect();
    return left < 0 || top < 0 || right > innerWidth || bottom > innerHeight
      || !button.contains(document.elementFromPoint((left + right) / 2, (top + bottom) / 2));
  }).map((button) => button.title));
  assert.deepEqual(await outside(), []);
  await page.locator("#context-menu .menu-item[title='New']").tap();
  await page.locator("#context-menu .menu-item[title='Text Document']").waitFor();
  assert.deepEqual(await outside(), [], "and so can those of a submenu");
  await context.close();
});
