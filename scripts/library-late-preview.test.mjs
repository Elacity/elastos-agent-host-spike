// A preview that comes late, as from a slow computer, covers nothing that the
// person has asked for since: no question, folder or other preview.
import assert from "node:assert/strict";
import test, { after, before } from "node:test";
import { json, openAppPages, openLibraryPage } from "./lib/app-page-fixture.mjs";

let pages;
before(async () => { pages = await openAppPages(); });
after(() => pages?.close());

/** Library whose files are read only when `answer(name)` says so. */
async function open() {
  const library = await openLibraryPage(pages), waiting = new Map();
  await library.page.route("**/api/provider/object/read", async (route) => {
    const { uri } = route.request().postDataJSON(), name = uri.split("/").at(-1);
    const status = await new Promise((resolve) => { waiting.set(name, resolve); });
    if (status) return json(route, { status: "error", message: `${name} could not be read` }, status);
    await json(route, { status: "ok", data: { data: Buffer.from(`Text of ${name}`).toString("base64"), object: { mime: "text/plain" } } });
  });
  const until = async (check) => {
    for (let turn = 0; !check(); turn += 1) {
      assert.ok(turn < 1000, "the file is asked for");
      await new Promise((done) => setTimeout(done, 20));
    }
  };
  return { ...library, dialog: library.page.locator("#dialog"),
    async ask(name, press = () => library.item(name).dblclick()) {
      await press();
      await until(() => waiting.has(name));
    },
    async answer(name, status = 0) {
      const read = library.page.waitForResponse((response) => response.url().endsWith("/object/read"));
      waiting.get(name)(status);
      waiting.delete(name);
      await (await read).finished();
      // What the page does with the answer is done after two pictures.
      await library.page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
    } };
}

test("a preview that nobody left is shown", { timeout: 60_000 }, async () => {
  const { ask, answer, context, dialog } = await open();
  await ask("Alpha.txt");
  await answer("Alpha.txt");
  await dialog.getByText("Text of Alpha.txt").waitFor();
  await context.close();
});

test("the window of a shared file that comes late does not take a question away", { timeout: 60_000 }, async () => {
  for (const meanwhile of [false, true]) {
    let release;
    const held = new Promise((done) => { release = done; });
    const { context, page, item } = await openLibraryPage(pages, { query: "&cid=bafyshared&name=photo.jpg&size=5",
      before: (page) => page.route("**/shared-file.js*", async (route) => { await held; await route.fallback(); }) });
    const dialog = page.locator("#dialog"), status = page.locator("#status-text");
    if (meanwhile) {
      await item("Gamma.txt").click({ button: "right" });
      await page.locator("#context-menu .menu-item").filter({ hasText: "Share with contacts" }).click();
      await dialog.getByRole("dialog").waitFor();
    }
    release();
    if (meanwhile) {
      await status.filter({ hasText: "The shared file did not open, because you went on. Open its link again." }).waitFor();
      assert.match(await dialog.getByRole("dialog").innerText(), /Gamma\.txt/, "the question still waits for its answer");
    } else {
      await dialog.getByRole("heading", { name: "File is ready" }).waitFor();
      await status.filter({ hasText: "Shared file is ready to download." }).waitFor();
    }
    await context.close();
  }
});

test("a shared file takes no question away that was opened before the folder was read whole", { timeout: 60_000 }, async () => {
  let release, asked;
  const held = new Promise((done) => { release = done; }), came = new Promise((done) => { asked = done; });
  // The files are there, and which of them are published is still to come.
  const { context, page, item } = await openLibraryPage(pages, { query: "&cid=bafyshared&name=photo.jpg&size=5",
    before: (page) => page.route("**/api/provider/documents/**", async (route) => { asked(); await held; await json(route, {}, 404); }) });
  const dialog = page.locator("#dialog"), status = page.locator("#status-text");
  await came;
  await item("Gamma.txt").click({ button: "right" });
  await page.locator("#context-menu .menu-item").filter({ hasText: "Share with contacts" }).click();
  await dialog.getByRole("dialog").waitFor();
  release();
  await status.filter({ hasText: /The shared file did not open|Shared file is ready/ }).waitFor();
  assert.match(await dialog.getByRole("dialog").innerText(), /Gamma\.txt/, "the question still waits for its answer");
  assert.equal(await status.textContent(), "The shared file did not open, because you went on. Open its link again.");
  await context.close();
});

const picture = (page) => page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
const share = async (page, item, name) => {
  await item(name).click({ button: "right" });
  await page.locator("#context-menu .menu-item").filter({ hasText: "Share with contacts" }).click();
  await page.locator("#dialog").getByRole("dialog").waitFor();
};
const WENT_ON = "The shared file did not open, because you went on. Open its link again.";

test("what the person did while Library opened comes before a shared file", { timeout: 120_000 }, async () => {
  for (const did of ["went to another folder", "answered a question", "opened a file", "types a name"]) {
    let release, asked, read;
    const held = new Promise((done) => { release = done; }), came = new Promise((done) => { asked = done; });
    const { context, page, item } = await openLibraryPage(pages, { query: "&cid=bafyshared&name=photo.jpg&size=5",
      before: async (page) => {
        await page.route("**/api/provider/documents/**", async (route) => { asked(); await held; await json(route, {}, 404); });
        await page.route("**/api/provider/object/read", async (route) => {
          await new Promise((done) => { read = done; });
          await json(route, { status: "ok", data: { data: Buffer.from("Text of Alpha").toString("base64"), object: { mime: "text/plain" } } });
        });
      } });
    const dialog = page.locator("#dialog"), status = page.locator("#status-text");
    await came;
    if (did === "went to another folder") {
      await item("Beta Folder").dblclick();
      await page.locator(".crumb-current").filter({ hasText: "Beta Folder" }).waitFor();
    } else if (did === "answered a question") {
      await share(page, item, "Gamma.txt");
      await dialog.getByRole("button", { name: "Cancel" }).click();
    } else if (did === "opened a file") {
      const reads = page.waitForRequest((request) => request.url().endsWith("/object/read"));
      await item("Alpha.txt").dblclick();
      await reads;
    } else {
      await item("Gamma.txt").click();
      await page.keyboard.press("F2");
      await page.locator(".rename-input").fill("Half a na");
    }
    release();
    await status.filter({ hasText: /The shared file did not open|Shared file is ready/ }).waitFor();
    assert.equal(await status.textContent(), WENT_ON, did);
    assert.equal(await dialog.isVisible(), false, did);
    if (did === "types a name") assert.equal(await page.locator(".rename-input").inputValue(), "Half a na");
    if (did === "opened a file") {
      read();
      await dialog.getByText("Text of Alpha").waitFor();
    }
    await context.close();
  }
});

test("Properties that come late take no question away", { timeout: 60_000 }, async () => {
  let release, asked;
  const held = new Promise((done) => { release = done; }), came = new Promise((done) => { asked = done; });
  const { context, page, item } = await openLibraryPage(pages, { before: async (page) => {
    await page.route("**/api/provider/object/stat", async (route) => {
      asked();
      await held;
      const { uri } = route.request().postDataJSON();
      await json(route, { status: "ok", data: { object: { schema: "elastos.library.object/v1", uri, name: "A folder", kind: "directory", revision: "r", metadata: {}, capabilities: [] } } });
    });
  } });
  const dialog = page.locator("#dialog");
  const properties = async () => {
    await page.locator("#more-button").click();
    await page.locator("#context-menu .menu-item").filter({ hasText: "Properties" }).last().click();
  };
  await properties();
  await came;
  await share(page, item, "Gamma.txt");
  const answered = page.waitForResponse((response) => response.url().endsWith("/object/stat"));
  release();
  await (await answered).finished();
  await picture(page);
  assert.match(await dialog.innerText(), /Share .*Gamma\.txt.* with your contacts\?/s, "the question still waits for its answer");
  // Asked for again, they come.
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await properties();
  await dialog.getByText("A folder properties").or(dialog.getByText("Documents properties")).first().waitFor();
  await context.close();
});

test("a late preview does not take a question away", { timeout: 60_000 }, async () => {
  const { ask, answer, context, dialog, item, page } = await open();
  await ask("Alpha.txt");
  await item("Gamma.txt").click({ button: "right" });
  await page.locator("#context-menu .menu-item").filter({ hasText: "Share with contacts" }).click();
  const question = dialog.getByRole("dialog");
  await question.waitFor();
  assert.match(await question.innerText(), /Gamma\.txt/);
  await answer("Alpha.txt");
  assert.equal(await dialog.getByText("Text of Alpha.txt").count(), 0);
  assert.match(await question.innerText(), /Gamma\.txt/, "the question still waits for its answer");
  assert.doesNotMatch(await page.locator("#status-text").textContent(), /Loading preview/, "nothing is on its way any more");
  await context.close();
});

test("a late preview does not come after a question that is answered already", { timeout: 60_000 }, async () => {
  const { ask, answer, context, dialog, item, page } = await open();
  await ask("Alpha.txt");
  await item("Gamma.txt").click({ button: "right" });
  await page.locator("#context-menu .menu-item").filter({ hasText: "Share with contacts" }).click();
  await dialog.getByRole("dialog").getByRole("button", { name: "Cancel" }).click();
  await dialog.waitFor({ state: "hidden" });
  await answer("Alpha.txt");
  assert.equal(await dialog.isVisible(), false);
  assert.doesNotMatch(await page.locator("#status-text").textContent(), /Loading preview/, "nothing is on its way any more");
  await context.close();
});

test("a late preview does not open over another folder", { timeout: 60_000 }, async () => {
  const { ask, answer, context, dialog, item, page } = await open();
  await ask("Alpha.txt");
  await item("Beta Folder").dblclick();
  await page.locator(".crumb-current").filter({ hasText: "Beta Folder" }).waitFor();
  await answer("Alpha.txt");
  assert.equal(await dialog.isVisible(), false);
  await context.close();
});

test("a preview of a folder that was left does not come after the way back", { timeout: 60_000 }, async () => {
  const { ask, answer, context, dialog, item, page } = await open();
  const folder = (name) => page.locator(".crumb-current").filter({ hasText: name }).waitFor();
  await ask("Alpha.txt");
  await item("Beta Folder").dblclick();
  await folder("Beta Folder");
  await page.locator("#back-button").click();
  await folder("Documents");
  await answer("Alpha.txt");
  assert.equal(await dialog.isVisible(), false);
  await item("Alpha.txt").waitFor();
  // Asked for again, it comes.
  await ask("Alpha.txt");
  await answer("Alpha.txt");
  await dialog.getByText("Text of Alpha.txt").waitFor();
  await context.close();
});

test("a read that fails after the folder was left says nothing", { timeout: 60_000 }, async () => {
  const { ask, answer, context, item, page } = await open();
  await ask("Alpha.txt");
  await item("Beta Folder").dblclick();
  await page.locator(".crumb-current").filter({ hasText: "Beta Folder" }).waitFor();
  await page.waitForFunction(() => document.querySelector("#status-text").textContent === "");
  await answer("Alpha.txt", 500);
  assert.equal(await page.locator("#status-text").textContent(), "");
  await context.close();
});

test("of two files opened together the second does not open after the folder was left", { timeout: 60_000 }, async () => {
  const { ask, answer, context, dialog, item, page } = await open();
  await item("Alpha.txt").click();
  await item("Gamma.txt").click({ modifiers: ["Shift"] });
  await ask("Alpha.txt", () => page.keyboard.press("Enter"));
  await item("Beta Folder").dblclick();
  await page.locator(".crumb-current").filter({ hasText: "Beta Folder" }).waitFor();
  let gamma = false;
  page.on("request", (request) => { gamma ||= request.url().endsWith("/object/read"); });
  await answer("Alpha.txt");
  assert.equal(gamma, false, "the second file is not read any more");
  assert.equal(await dialog.isVisible(), false);
  await context.close();
});

test("the second of two files opened together takes no question away that was opened while the first came", { timeout: 60_000 }, async () => {
  let release, asked;
  const held = new Promise((done) => { release = done; }), came = new Promise((done) => { asked = done; });
  const { context, page, item } = await openLibraryPage(pages, { before: async (page) => {
    // Nothing in Home opens these two, so Library offers them as a download.
    await page.route("**/api/provider/object/list", async (route) => {
      const { uri } = route.request().postDataJSON();
      const object = (name, kind = "file") => ({ schema: "elastos.library.object/v1", uri: `${uri}/${name}`, name, kind, mime: "application/octet-stream", size: 1,
        revision: "r", metadata: {}, viewers: [], capabilities: ["open", "properties", "download", "publish"] });
      await json(route, { status: "ok", data: { uri, objects: ["one.bin", "two.bin", "Gamma.txt"].map((name) => object(name)), object: { ...object("Documents", "directory"), uri } } });
    });
    await page.route("**/api/provider/object/download/raw*", async (route) => {
      asked();
      await held;
      await route.fulfill({ body: "x", contentType: "application/octet-stream" });
    });
  } });
  const dialog = page.locator("#dialog");
  await item("one.bin").click();
  await item("two.bin").click({ modifiers: ["Shift"] });
  await page.keyboard.press("Enter");
  await dialog.locator("[data-dialog-confirm]").click();
  await came;
  await share(page, item, "Gamma.txt");
  release();
  await page.locator("#status-text").filter({ hasText: "Downloaded one.bin." }).waitFor();
  await picture(page);
  assert.match(await dialog.innerText(), /Share .*Gamma\.txt.* with your contacts\?/s, "the question still waits for its answer");
  await context.close();
});

test("a folder that was left says nothing when it does not open", { timeout: 60_000 }, async () => {
  const { context, item, page } = await open();
  let refuse;
  await page.route("**/api/provider/object/list", async (route) => {
    if (!route.request().postDataJSON().uri.endsWith("/Beta Folder")) return route.fallback();
    await new Promise((resolve) => { refuse = resolve; });
    await json(route, { status: "error", message: "Beta Folder could not be read" }, 500);
  });
  const asked = page.waitForRequest((request) => request.url().endsWith("/object/list") && request.postDataJSON().uri.endsWith("/Beta Folder"));
  await item("Beta Folder").dblclick();
  await asked;
  await page.locator(".place").filter({ hasText: "Home" }).click();
  await page.locator(".crumb-current").filter({ hasText: "Home" }).waitFor();
  await page.waitForFunction(() => document.querySelector("#status-text").textContent === "");
  const answered = page.waitForResponse((response) => response.status() === 500);
  refuse();
  await (await answered).finished();
  await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
  assert.equal(await page.locator("#status-text").textContent(), "");
  await context.close();
});

test("of two previews the one asked for last stays, whichever comes last", { timeout: 60_000 }, async () => {
  const { ask, answer, context, dialog } = await open();
  await ask("Alpha.txt");
  await ask("Gamma.txt");
  await answer("Gamma.txt");
  await dialog.getByText("Text of Gamma.txt").waitFor();
  await answer("Alpha.txt");
  assert.equal(await dialog.getByText("Text of Alpha.txt").count(), 0);
  assert.equal(await dialog.getByText("Text of Gamma.txt").isVisible(), true);
  await context.close();
});
