// On a phone one tap opens. What else can be done with a file stands on it.
import assert from "node:assert/strict";
import test from "node:test";
import { DOCUMENTS, libraryItem, startHomePages } from "./lib/home-pages-fixture.mjs";

const files = () => [
  libraryItem("Birthday list.txt", "text/plain", { daysAgo: 1 }),
  libraryItem("Summer house", "inode/directory"),
  libraryItem("Beach.txt", "text/plain", { uri: `${DOCUMENTS}/Summer house/Beach.txt` }),
  libraryItem("Boat.txt", "text/plain", { uri: `${DOCUMENTS}/Summer house/Boat.txt` }),
];
const item = (library, name) => library.locator(".item").filter({ hasText: name });
const documentsOpened = (home) => home.launches.filter(([target]) => target === "documents").map(([, query]) => query.uri);

test("one tap opens a file and a folder, and a second tap by habit opens nothing more", { timeout: 90_000 }, async (t) => {
  const home = await startHomePages(t);
  home.items = files();
  const visit = await home.visit({ phone: true });
  const library = await visit.openLibrary();
  assert.equal(await item(library, "Birthday").locator(".item-facts").innerText(), "Yesterday · Text · 1.0 KB");
  await item(library, "Birthday").locator(".item-name").tap();
  await visit.windowOf("documents").waitFor();
  assert.deepEqual(documentsOpened(home), [`${DOCUMENTS}/Birthday list.txt`]);
  await visit.context.close();

  const again = await home.visit({ phone: true });
  const list = await again.openLibrary();
  // By the second tap another file can already lie under the finger. The browser gives each tap the moment of the finger,
  // whatever the page did meanwhile, so the second one is a third of a second later here on a slow computer too.
  await item(list, "Summer house").evaluate((row) => {
    const tap = (on, detail, at) => on.dispatchEvent(Object.defineProperty(
      new MouseEvent("click", { bubbles: true, cancelable: true, detail }), "timeStamp", { value: at }));
    const first = performance.now();
    window.tapFile = (name, at) => tap([...document.querySelectorAll(".item")].find((other) => other.textContent.includes(name)), 1, first + at);
    tap(row, 1, first);
  });
  await item(list, "Beach.txt").waitFor();
  await list.evaluate(() => window.tapFile("Beach.txt", 333));
  // What a tap opens is asked of Home at once, so the next tap that counts comes after anything the second one opened.
  await list.evaluate(() => window.tapFile("Boat.txt", 1_000));
  await again.windowOf("documents").waitFor();
  assert.deepEqual(documentsOpened(home), [`${DOCUMENTS}/Birthday list.txt`, `${DOCUMENTS}/Summer house/Boat.txt`], "the second tap opened a file");
  assert.deepEqual(home.errors, []);
});

test("three dots on every file hold the rest, large enough for a thumb; Delete goes to the Trash", { timeout: 90_000 }, async (t) => {
  const home = await startHomePages(t);
  home.items = files();
  const visit = await home.visit({ phone: true });
  const library = await visit.openLibrary();
  assert.equal(await library.locator(".item-more:visible").count(), 2);
  const dots = library.getByRole("button", { name: "More for Birthday list.txt" });
  const size = await dots.boundingBox();
  assert.ok(size.width >= 44 && size.height >= 44, JSON.stringify(size));
  await dots.tap();
  const entries = library.locator("#context-menu .menu-item:visible");
  const labels = (await entries.allInnerTexts()).map((label) => label.trim());
  for (const label of ["Open", "Download", "Share with contacts", "Rename", "Delete", "Properties"]) assert.ok(labels.includes(label), `${label}: ${labels}`);
  for (const box of await entries.evaluateAll((nodes) => nodes.map((node) => node.getBoundingClientRect().toJSON()))) {
    assert.ok(box.height >= 44 && box.left >= 0 && box.right <= 390 && box.bottom <= 844, JSON.stringify(box));
  }
  assert.deepEqual(documentsOpened(home), [], "the dots do not open the file");
  assert.equal(await library.locator(".item-action:visible").count(), 0, "a phone's row has only the dots");
  const deleted = visit.page.waitForResponse((answer) => answer.url().endsWith("/provider/object/trash") && answer.request().method() === "POST");
  await entries.filter({ hasText: /^Delete$/ }).tap();
  await deleted;
  assert.ok(home.requests.some(([operation, uri]) => operation === "trash" && uri === `${DOCUMENTS}/Birthday list.txt`));
  assert.ok(!home.requests.some(([operation]) => operation === "delete_permanently"));
  assert.deepEqual(home.errors, []);
});

test("on a computer one press marks, and Open, Share and the dots stand on the marked file", { timeout: 90_000 }, async (t) => {
  const home = await startHomePages(t);
  home.items = [...files(), libraryItem("Shopping.txt", "text/plain")];
  const visit = await home.visit();
  const library = await visit.openLibrary();
  const row = item(library, "Birthday");
  await row.locator(".item-name").click();
  assert.equal(await row.getAttribute("data-selected"), "true");
  assert.deepEqual(documentsOpened(home), []);
  const [open, share, dots] = ["Open Birthday list.txt", "Share Birthday list.txt", "More for Birthday list.txt"]
    .map((name) => library.getByRole("button", { name, exact: true }));
  const boxes = await Promise.all([open, share, dots].map((button) => button.boundingBox()));
  const [first, second, third] = boxes;
  assert.ok(first.x + first.width <= second.x && second.x + second.width <= third.x, JSON.stringify(boxes));
  // Sharing asks first, as it does from the menu.
  await share.click();
  await library.locator("#dialog").getByText(/^Share/).first().waitFor();
  assert.ok(!home.requests.some(([operation]) => operation === "publish"), "nothing is shared before the yes");
  await library.locator("#dialog [data-dialog-close]").first().click();
  await open.click();
  await visit.windowOf("documents").waitFor();
  assert.deepEqual(documentsOpened(home), [`${DOCUMENTS}/Birthday list.txt`]);
  await visit.windowOf("documents").locator('[data-action="close"]').click();
  await visit.windowOf("documents").waitFor({ state: "detached" });
  // Who presses twice on a file means the file, also where its Share button comes up under the pointer.
  const other = await item(library, "Shopping").boundingBox();
  await visit.page.mouse.dblclick(second.x + second.width / 2, other.y + other.height / 2);
  await visit.windowOf("documents").waitFor();
  assert.deepEqual(documentsOpened(home).slice(1), [`${DOCUMENTS}/Shopping.txt`]);
  assert.equal(await library.locator("#dialog:not(.hidden)").count(), 0, "and shares nothing");
  assert.deepEqual(home.errors, []);
});

test("the keyboard opens the file it stands on, and reaches its dots", { timeout: 90_000 }, async (t) => {
  const home = await startHomePages(t);
  home.items = files();
  const visit = await home.visit();
  const library = await visit.openLibrary();
  const row = item(library, "Birthday");
  await row.focus();
  await visit.page.keyboard.press("Tab");
  const focused = () => library.evaluate(() => document.activeElement.getAttribute("aria-label") || document.activeElement.textContent.trim());
  assert.equal(await focused(), "More for Birthday list.txt");
  await visit.page.keyboard.press("Enter");
  await library.locator("#context-menu:not(.hidden)").waitFor();
  assert.equal(await focused(), "Open", "the menu has the keyboard");
  assert.deepEqual(documentsOpened(home), []);
  await visit.page.keyboard.press("Escape");
  assert.equal(await focused(), "More for Birthday list.txt", "Escape gives the keyboard back");
  await row.focus();
  await visit.page.keyboard.press("Enter");
  await visit.windowOf("documents").waitFor();
  assert.deepEqual(documentsOpened(home), [`${DOCUMENTS}/Birthday list.txt`]);
});

test("who chooses a file for a chat marks it with a tap and sends it with the button", { timeout: 90_000 }, async (t) => {
  const home = await startHomePages(t);
  home.items = files();
  const visit = await home.visit({ phone: true });
  const library = await visit.openLibrary();
  const chooser = await library.evaluate(() => {
    const url = new URL(location.href);
    url.searchParams.set("mode", "attach");
    url.searchParams.set("returnTarget", "chat-room");
    return url.href;
  });
  await library.goto(chooser);
  await library.locator(".item").first().waitFor();
  await library.evaluate(() => { document.documentElement.dataset.elFormFactor = "phone"; });
  await item(library, "Birthday").locator(".item-name").tap();
  assert.equal(await item(library, "Birthday").getAttribute("data-selected"), "true");
  assert.equal(await library.locator("#picker-action-button").innerText(), "Attach to Chat");
  assert.ok(!home.requests.some(([operation]) => operation.startsWith("download")), "one tap sends nothing");
  await item(library, "Summer house").locator(".item-name").tap();
  await item(library, "Beach.txt").waitFor();
});
