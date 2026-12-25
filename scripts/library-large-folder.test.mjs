#!/usr/bin/env node
// Library with 20,000 files in one folder: what the page builds, asks for and
// draws again. The numbers are counts of work, not seconds, so that they are
// the same on every computer.
import assert from "node:assert/strict";
import test from "node:test";
import { FOLDER, HOME, largeFolder, listedFile, openLargeFolder } from "./lib/large-folder-fixture.mjs";

const COUNT = 20_000;
const ROW = 36; // pixels, --explorer-row in library.css
const MOST_ROWS = 250; // for a window of 760 pixels
const names = page => page.locator(".item .item-name").allTextContents();
const made = page => page.evaluate(() => window.__work.made);

async function open(t, options = {}) {
  const files = largeFolder(COUNT);
  const library = await openLargeFolder({ objects: () => files, ...options });
  t.after(() => library.close());
  await library.page.goto(library.address);
  await library.page.locator(".item").first().waitFor({ timeout: 60000 });
  await library.page.waitForFunction(() => document.querySelector("#footer-left").textContent === "20000 items");
  const lists = () => library.asked.filter(({ op, payload }) => op === "list" && payload.uri === FOLDER).length;
  return { ...library, files, lists };
}

async function scrollTo(page, line) {
  await page.evaluate(top => new Promise(done => {
    document.querySelector("#content").scrollTop = top;
    requestAnimationFrame(() => requestAnimationFrame(() => requestAnimationFrame(done)));
  }), line * ROW);
}

/** Where the folder's first item would be, told by each built one: the same for all when every one is at its place. */
const origins = page => page.evaluate(row => {
  const content = document.querySelector("#content");
  const items = [...content.querySelectorAll(".item")].map(item => ({
    index: Number(item.querySelector(".item-name").textContent.slice(5, 10)) - 1, place: item.getBoundingClientRect(),
  }));
  const lefts = [...new Set(items.map(({ place }) => Math.round(place.left)))].sort((a, b) => a - b);
  const lineHeight = content.dataset.view === "grid" ? 123 : row;
  const top = content.getBoundingClientRect().top - content.scrollTop;
  return {
    columns: lefts.length,
    lines: [...new Set(items.map(({ index, place }) => Math.round(place.top - top - Math.floor(index / lefts.length) * lineHeight)))],
    inOrder: items.every(({ index, place }) => lefts[index % lefts.length] === Math.round(place.left)),
  };
}, ROW);

test("a folder with 20,000 files builds the rows that are looked at", async t => {
  const { page, lists, errors } = await open(t);
  assert.equal(lists(), 1);
  assert.ok(await page.locator(".item").count() <= MOST_ROWS);
  assert.ok(await made(page) <= MOST_ROWS, `${await made(page)} rows were made`);
  // The end is one movement away, and every row is where it belongs.
  const { lines } = await origins(page);
  assert.equal(lines.length, 1);
  await scrollTo(page, COUNT);
  assert.equal((await names(page)).at(-1), `Item ${COUNT}.pdf`);
  assert.ok(await page.locator(".item").filter({ hasText: `Item ${COUNT}.pdf` }).evaluate(row => {
    const place = row.getBoundingClientRect();
    return place.top >= 0 && place.bottom <= innerHeight;
  }));
  await scrollTo(page, 9_000);
  const shown = await page.evaluate(line => {
    const content = document.querySelector("#content").getBoundingClientRect();
    const row = document.elementFromPoint(content.left + 200, content.top + content.height / 2).closest(".item");
    return { name: row.querySelector(".item-name").textContent, line: Math.round((document.querySelector("#content").scrollTop + content.height / 2) / line) };
  }, ROW);
  assert.ok(Math.abs(Number(shown.name.slice(5, 10)) - shown.line) <= 2, JSON.stringify(shown));
  assert.deepEqual(await origins(page), { columns: 1, lines, inOrder: true });
  assert.ok(await page.locator(".item").count() <= MOST_ROWS);
  assert.ok(await made(page) <= 4 * MOST_ROWS);
  assert.deepEqual(errors, []);
});

test("a search draws what it found, once for each letter", async t => {
  const { page, asked } = await open(t);
  const before = asked.length;
  for (const [text, found] of [["i", COUNT], ["it", COUNT], ["item 1999", 10], ["item 19999", 1]]) {
    const from = await made(page);
    await page.locator("#search").evaluate((input, text) => { input.value = text; input.dispatchEvent(new Event("input", { bubbles: true })); }, text);
    await page.waitForFunction(found => document.querySelector("#footer-left").textContent === `${found} item${found === 1 ? "" : "s"}`, found);
    assert.ok(await made(page) - from <= MOST_ROWS);
  }
  assert.deepEqual(await names(page), ["Item 19999.pdf"]);
  assert.equal(asked.slice(before).filter(({ payload }) => payload.uri === FOLDER).length, 0, "a search asks Home for nothing");
});

test("a change in another window is shown without a new listing, and leaves the person where they are", async t => {
  const { page, files, lists, tell } = await open(t);
  const rename = (index, name) => {
    const old = files[index].uri;
    files[index] = { ...listedFile(FOLDER, name, index + 1), revision: `rev:${name}` };
    tell({ op: "rename", uri: files[index].uri, details: { old_uri: old, object: files[index] } });
  };
  // Home does not say what changed before the page listened. So the first
  // change after that lists the folder once.
  const first = page.waitForResponse(answer => answer.url().endsWith("/api/provider/object/list") && answer.request().postDataJSON().uri === FOLDER);
  rename(0, "Item 00000 first.jpg");
  await first;
  await page.locator(".item").filter({ hasText: "Item 00000 first.jpg" }).waitFor();
  assert.equal(lists(), 2);

  await scrollTo(page, 9_000);
  await page.locator(".item").filter({ hasText: "Item 09010" }).click();
  const place = await page.evaluate(() => document.querySelector("#content").scrollTop);
  rename(9_010, "Item 09011 renamed.jpg");
  await page.locator(".item").filter({ hasText: "Item 09011 renamed.jpg" }).waitFor();
  assert.equal(lists(), 2, "Home said all there is to know");
  assert.equal(await page.evaluate(() => document.querySelector("#content").scrollTop), place);
  assert.equal(await page.locator('.item[data-selected="true"]').textContent().then(text => text.includes("Item 09010")), true);
  await page.keyboard.press("F2");
  assert.equal(await page.locator(".rename-input").inputValue(), "Item 09010.pdf", "and the shortcuts of the chosen file go on");
  await page.keyboard.press("Escape");
  tell({ op: "delete_permanently", uri: files[9_010].uri, details: {} });
  await page.waitForFunction(() => document.querySelector("#footer-left").textContent === "19999 items");
  assert.equal(lists(), 2);
});

test("shortcuts, a new name and the other view work far down in the folder", async t => {
  const { page, asked } = await open(t);
  await scrollTo(page, 9_000);
  const chosen = page.locator(".item").filter({ hasText: "Item 09010" });
  await chosen.click();
  await scrollTo(page, 15_000);
  assert.equal(await chosen.count(), 0);
  await page.keyboard.press("F2");
  const field = page.locator(".rename-input");
  await field.waitFor();
  assert.equal(await field.inputValue(), "Item 09010.pdf");
  // The field stays while the folder is scrolled.
  await field.fill("Another name.pdf");
  await scrollTo(page, 9_300);
  assert.equal(await field.inputValue(), "Another name.pdf");
  await page.keyboard.press("Enter");
  await page.waitForFunction(() => !document.querySelector(".rename-input"));
  assert.deepEqual(asked.filter(({ op }) => op === "rename").map(({ payload }) => payload.name), ["Another name.pdf"]);

  await scrollTo(page, 12_000);
  await page.locator("#grid-button").evaluate(button => button.click());
  assert.ok(await page.locator(".item").filter({ hasText: "Item 12000" }).evaluate(row => {
    const place = row.getBoundingClientRect();
    return place.bottom > 0 && place.top < innerHeight;
  }), "the other view shows the same place");
  const icons = await origins(page);
  assert.ok(icons.columns > 3, `${icons.columns} columns of icons`);
  assert.deepEqual([icons.lines.length, icons.inOrder], [1, true], "each icon is at its place");
  assert.ok(await page.locator(".item").count() <= 2 * MOST_ROWS);
});

test("a new document in a large folder gets its name", async t => {
  const { page, asked } = await open(t);
  await page.locator("#more-button").click();
  await page.locator("#context-menu button").filter({ hasText: "New" }).first().hover();
  await page.locator("#context-menu button").filter({ hasText: "Text Document" }).first().click();
  const field = page.locator(".rename-input");
  await field.waitFor();
  assert.equal(await field.evaluate(input => {
    const place = input.getBoundingClientRect();
    return document.activeElement === input && place.top >= 0 && place.bottom <= innerHeight;
  }), true, "the field is on the screen");
  await field.fill("Notes.txt");
  await page.keyboard.press("Enter");
  await page.waitForFunction(() => !document.querySelector(".rename-input"));
  assert.deepEqual(asked.filter(({ op }) => op === "write").map(({ payload }) => payload.uri), [`${FOLDER}/Notes.txt`]);
});

test("the other places are asked for one after another, and a long one is left for later", async t => {
  let open_ = 0, most = 0;
  const library = await openLargeFolder({
    objects: () => largeFolder(3),
    async answer(op, { uri, ahead }) {
      if (op !== "list" || uri === FOLDER) return undefined;
      most = Math.max(most, open_ += 1);
      await new Promise(next => setTimeout(next, 20));
      open_ -= 1;
      if (uri === `${HOME}/Pictures`) return ahead ? { uri, objects: [], later: true } : { uri, objects: [listedFile(uri, "Here.jpg", 1)] };
      return { uri, objects: [] };
    },
  });
  t.after(() => library.close());
  const { page, asked } = library;
  await page.goto(library.address);
  await page.waitForFunction(() => window.__libraryPerf.folderCacheSize >= 7, null, { timeout: 30000 });
  assert.equal(most, 1);
  const ahead = asked.filter(({ op, payload }) => op === "list" && payload.uri !== FOLDER);
  assert.ok(ahead.length >= 7 && ahead.every(({ payload }) => payload.ahead === true));
  await page.locator('.place[data-root-id="pictures"]').click();
  await page.locator(".item").filter({ hasText: "Here.jpg" }).waitFor();
});
