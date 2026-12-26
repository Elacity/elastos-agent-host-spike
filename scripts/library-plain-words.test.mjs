// Library's list says "PDF" and "Tuesday"; the exact type and time stand under Properties.
import assert from "node:assert/strict";
import test from "node:test";
import { libraryItem, startHomePages } from "./lib/home-pages-fixture.mjs";

test("the list uses everyday words, and Properties keeps the exact ones", { timeout: 90_000 }, async (t) => {
  const home = await startHomePages(t);
  const sheet = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
  home.items = [libraryItem("Rent contract 2027.pdf", "application/pdf", { daysAgo: 1 }), libraryItem("Travel budget.xlsx", sheet, { daysAgo: 400 })];
  const visit = await home.visit();
  const library = await visit.openLibrary();
  const cell = (name, part) => library.locator(".item").filter({ hasText: name }).locator(part);
  assert.equal(await cell("Rent", ".item-type").innerText(), "PDF");
  assert.equal(await cell("Rent", ".item-date").innerText(), "Yesterday");
  assert.equal(await cell("Travel", ".item-type").innerText(), "Table");
  assert.match(await cell("Travel", ".item-date").innerText(), /^\d{1,2} [A-Z][a-z]+ \d{4}$/);
  for (const part of [".item-type", ".item-date"]) {
    assert.ok(await cell("Travel", part).evaluate((node) => node.scrollWidth <= node.clientWidth), `${part} is not cut off`);
  }
  const exact = await cell("Travel", ".item-date").getAttribute("title");
  await cell("Travel", ".item-name").click({ button: "right" });
  await library.locator("#context-menu .menu-item").filter({ hasText: "Properties" }).click();
  const properties = await library.locator(".window-item-properties").innerText();
  assert.ok(properties.includes(sheet), "the exact type");
  assert.ok(properties.includes(exact), "the exact time");
  assert.deepEqual(home.errors, []);
});
