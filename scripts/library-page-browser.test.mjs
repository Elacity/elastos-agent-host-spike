// The real Library page in a browser, with a small Home behind it that changes
// its folder as the real one does and reports each change as an event.
import { pageFolder } from "./lib/app-page-folder.mjs";
import assert from "node:assert/strict";
import * as http from "./lib/stand-in.mjs";
import test from "node:test";
import { readFile } from "node:fs/promises";
import { extname, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";

const { chromium } = await importProductSmokePlaywright();
const root = fileURLToPath(new URL("../", import.meta.url));
const FOLDER = "localhost://Users/person/Documents";
const PIXEL = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", "base64");
const TYPES = { ".js": "text/javascript", ".css": "text/css", ".html": "text/html", ".svg": "image/svg+xml", ".woff2": "font/woff2" };

function item(name, extra = {}) {
  return {
    schema: "elastos.library.object/v1", uri: `${FOLDER}/${name}`, name, kind: "file", mime: "application/pdf",
    size: 128, created_at: 1780000000, modified_at: 1780000000, revision: `rev:${name}`, viewer: null, viewers: [],
    capabilities: ["open", "read", "download", "rename", "trash", "delete_permanently", "publish", "unpublish"],
    metadata: {}, published: false, ...extra,
  };
}

async function openLibrary(t, names) {
  let objects = names.map((entry) => (typeof entry === "string" ? item(entry) : item(entry.name, entry)));
  const streams = new Set();
  const requests = [];
  const refusals = new Map();
  // What an earlier release published from Documents.
  const documents = [];
  // What another window or this one changed. Library reads the folder again.
  const announce = (uri) => {
    const data = JSON.stringify({ schema: "elastos.library.events/v1", events: [{ uri }] });
    for (const stream of streams) stream.write(`event: library-events\ndata: ${data}\n\n`);
  };
  const operations = {
    roots: () => ({ roots: [{ schema: "elastos.library.root/v1", id: "documents", label: "Documents", uri: FOLDER, kind: "directory" }] }),
    list: () => ({ objects, object: { ...item("Documents"), uri: FOLDER, kind: "directory", metadata: { readonly: false } } }),
    rename({ uri, name }) {
      objects = objects.map((object) => (object.uri === uri ? item(name) : object));
      return { object: item(name) };
    },
    trash({ uri }) {
      objects = objects.filter((object) => object.uri !== uri);
      return {};
    },
    publish({ uri }) {
      objects = objects.map((object) => (object.uri === uri ? { ...object, published: true, published_cid: "bafyshared" } : object));
      return {};
    },
    unpublish({ uri }) {
      objects = objects.map((object) => (object.uri === uri ? { ...object, published: false, published_cid: null } : object));
      return { availability: { note: "Home could not confirm deletion of the stored copy." } };
    },
  };
  const server = http.createServer(async (request, response) => {
    const url = new URL(request.url, "http://library.invalid");
    const json = (value) => {
      response.writeHead(200, { "content-type": "application/json" });
      response.end(JSON.stringify(value));
    };
    if (url.pathname === "/api/provider/object/events/stream") {
      response.writeHead(200, { "content-type": "text/event-stream" });
      response.write(":ok\n\n");
      streams.add(response);
      response.on("close", () => streams.delete(response));
      return;
    }
    if (url.pathname === "/api/provider/object/download/raw") {
      // As Home does: other letters are not in this header.
      const name = url.searchParams.get("uri").split("/").pop() + (url.searchParams.get("archive") ? ".zip" : "");
      response.writeHead(200, {
        "content-type": "application/octet-stream",
        "content-disposition": `attachment; filename="${name.replace(/[^ -~]/g, "_")}"`,
      });
      response.end(name.endsWith(".png") ? PIXEL : "bytes");
      return;
    }
    if (url.pathname === "/api/provider/object/upload") {
      for await (const chunk of request) void chunk;
      const uri = url.searchParams.get("uri");
      requests.push({ op: "upload", uri });
      if (uri.endsWith("/taken.jpg")) return json({ status: "error", code: "library_error", message: "This name is taken" });
      objects = [...objects, item(uri.split("/").pop())];
      return json({ status: "ok", data: { object: objects.at(-1) } });
    }
    if (url.pathname === "/api/provider/documents/summary") return json({ status: "ok", data: { documents } });
    if (url.pathname.startsWith("/api/provider/object/")) {
      const op = url.pathname.split("/").pop();
      let body = "";
      for await (const chunk of request) body += chunk;
      const payload = JSON.parse(body || "{}");
      requests.push({ op, ...payload });
      if (refusals.has(op)) return json({ status: "error", ...refusals.get(op) });
      const data = operations[op](payload);
      json({ status: "ok", data });
      if (!["roots", "list"].includes(op)) announce(payload.uri);
      return;
    }
    const [, app, file] = url.pathname.match(/^\/apps\/([a-z-]+)\/(.*)$/) || [];
    const path = resolve(root, pageFolder(app || ""), file || "index.html");
    assert(path.startsWith(root), url.pathname);
    const bytes = await readFile(path).catch(() => null);
    response.writeHead(bytes ? 200 : 404, { "content-type": TYPES[extname(path)] || "application/octet-stream" });
    response.end(bytes || "");
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  const browser = await chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(async () => {
    await browser.close();
    server.closeAllConnections();
    await new Promise((done) => server.close(done));
  });
  const page = await browser.newPage({ viewport: { width: 1100, height: 800 } });
  await page.goto(`http://127.0.0.1:${server.address().port}/apps/library/#home_token=person`);
  const row = (name) => page.locator(`.item[data-uri="${FOLDER}/${name}"]`);
  await row(objects[0].name).waitFor();
  const lists = () => requests.filter(({ op }) => op === "list").length;
  return {
    page,
    row,
    requests,
    refusals,
    documents,
    status: page.locator("#status-text"),
    async choose(name, label) {
      await row(name).click({ button: "right" });
      await page.locator("#context-menu .menu-item").filter({ hasText: new RegExp(`^${label}$`) }).click();
    },
    /** Another change in the folder, until Library has read the folder again and drawn it. */
    async changeElsewhere({ without } = {}) {
      const before = lists();
      const added = `from-another-window-${before}.pdf`;
      objects = [...objects.filter(({ name }) => name !== without), item(added)];
      announce(`${FOLDER}/another`);
      // Library can still be reading the folder for its own last action.
      await row(added).waitFor();
      assert.ok(lists() > before, "Library read the folder again");
    },
  };
}

test("What Library said and what is selected stay when the folder is read again", { timeout: 60_000 }, async (t) => {
  const { page, row, status, choose, changeElsewhere } = await openLibrary(t, [
    { name: "shared.pdf", published: true, published_cid: "bafyshared" }, "letter.pdf", "old.pdf",
  ]);
  const says = async (text) => {
    await status.filter({ hasText: text }).waitFor();
    await changeElsewhere();
    assert.equal(await status.textContent(), text);
  };
  await choose("shared.pdf", "Stop sharing");
  await says("Stopped sharing shared.pdf. Home could not confirm deletion of the stored copy. Copies others downloaded stay with them.");
  await choose("old.pdf", "Delete");
  await says("Moved old.pdf to Trash.");
  await choose("letter.pdf", "Rename");
  await page.locator(".rename-input").fill("brief.pdf");
  await page.keyboard.press("Enter");
  await says("Renamed letter.pdf to brief.pdf.");

  await row("brief.pdf").click();
  await row("shared.pdf").click({ modifiers: ["ControlOrMeta"] });
  await changeElsewhere();
  assert.equal(await page.locator("#footer-left").textContent(), "2 selected · 6 items");
  assert.equal(await page.locator('.item[data-selected="true"]').count(), 2);
  // An item that is gone is not selected any more.
  await changeElsewhere({ without: "shared.pdf" });
  assert.equal(await page.locator("#footer-left").textContent(), "1 selected · 6 items");
});

test("Library says what it did also when a name holds a number or a word that errors use", { timeout: 60_000 }, async (t) => {
  const { page, status, choose, refusals } = await openLibrary(t, ["Angebot 450.pdf", "runtime.pdf"]);
  await choose("Angebot 450.pdf", "Share with contacts");
  await page.locator("#dialog button").filter({ hasText: "Share" }).click();
  await status.filter({ hasText: "Shared Angebot 450.pdf with your contacts." }).waitFor();
  // Home's sentence names the file that is in the way.
  const refusal = "Home cannot open Documents/Work/Angebot 450.pdf, so nothing in this folder was moved to Trash. "
    + "You can still delete the other files one by one.";
  refusals.set("trash", { message: refusal });
  await choose("runtime.pdf", "Delete");
  await status.filter({ hasText: refusal }).waitFor();
  // A technical text stays one general sentence.
  refusals.set("trash", { message: "library object revision precondition failed" });
  await choose("runtime.pdf", "Delete");
  await status.filter({ hasText: "Library action could not be completed." }).waitFor();
});

test("A new name keeps the type of the file", { timeout: 60_000 }, async (t) => {
  const { page, row, status, choose, requests } = await openLibrary(t, [
    "photo.jpg", "notes.txt", "Rechnung Nr. 12", { name: "Trip 1.2", kind: "directory" },
  ]);
  const rename = async (name, type, wanted) => {
    await choose(name, "Rename");
    const input = page.locator(".rename-input");
    await input.waitFor();
    await type(input);
    await page.keyboard.press("Enter");
    await status.filter({ hasText: `Renamed ${name} to ${wanted}.` }).waitFor();
    await row(wanted).waitFor();
    assert.equal(requests.filter(({ op }) => op === "rename").at(-1).name, wanted);
  };
  // What is typed replaces what is selected.
  await rename("photo.jpg", () => page.keyboard.type("Beach"), "Beach.jpg");
  await rename("Beach.jpg", (input) => input.fill("St. Moritz"), "St. Moritz.jpg");
  await rename("notes.txt", (input) => input.fill("notes.md"), "notes.md");
  await rename("Rechnung Nr. 12", () => page.keyboard.type("Rechnung"), "Rechnung");
  await rename("Trip 1.2", () => page.keyboard.type("Trip"), "Trip");
});

test("A download has the name that the person sees", { timeout: 60_000 }, async (t) => {
  const { page, choose } = await openLibrary(t, [
    "März.pdf", "Счёт.pdf", "plain.pdf", { name: "Fotos Übersee", kind: "directory" },
  ]);
  const saved = async (name, label) => {
    const [download] = await Promise.all([page.waitForEvent("download"), choose(name, label)]);
    return download.suggestedFilename();
  };
  for (const name of ["März.pdf", "Счёт.pdf", "plain.pdf"]) assert.equal(await saved(name, "Download"), name);
  assert.equal(await saved("Fotos Übersee", "Download"), "Fotos Übersee.tar.gz");
  assert.equal(await saved("Fotos Übersee", "Download as ZIP"), "Fotos Übersee.zip");
});

test("Files that are dropped together arrive without the one that cannot", { timeout: 60_000 }, async (t) => {
  const { page, row, status, requests } = await openLibrary(t, ["old.pdf"]);
  await page.locator("#content").evaluate((content) => {
    const files = ["first.jpg", "Album", "taken.jpg", "last.jpg"].map((name) => new File(["photo"], name, { type: "image/jpeg" }));
    const items = files.map((file) => ({ kind: "file", webkitGetAsEntry: () => ({ isDirectory: file.name === "Album" }) }));
    const drop = new Event("drop", { bubbles: true, cancelable: true });
    Object.defineProperty(drop, "dataTransfer", { value: { files, items } });
    content.dispatchEvent(drop);
  });
  await status.filter({ hasText: "Uploaded 2 of 4 files." }).waitFor();
  await row("last.jpg").waitFor();
  assert.deepEqual(requests.filter(({ op }) => op === "upload").map(({ uri }) => uri.split("/").pop()),
    ["first.jpg", "taken.jpg", "last.jpg"]);
  assert.deepEqual(await page.locator(".upload-row").evaluateAll((rows) => rows.map((each) => each.innerText.replace(/\s+/g, " ").trim())), [
    "first.jpg Complete",
    "taken.jpg Upload not confirmed. This name is taken. Check the destination before retrying.",
    "last.jpg Complete",
    "Album Not uploaded. Folders cannot be uploaded.",
  ]);
});

test("Uploads go on when Home keeps one old file where it is", { timeout: 60_000 }, async (t) => {
  const { page, row, status, refusals } = await openLibrary(t, ["a.pdf"]);
  refusals.set("trash", { message: "Home cannot open a.pdf, so nothing was moved to Trash." });
  await page.locator("#file-input").setInputFiles(["a.pdf", "b.pdf"].map((name) => (
    { name, mimeType: "application/pdf", buffer: Buffer.from("scan") }
  )));
  await page.locator("#dialog button").filter({ hasText: "Replace" }).click();
  await status.filter({ hasText: "Uploaded 1 of 2 files. Home cannot open a.pdf, so nothing was moved to Trash." }).waitFor();
  await row("b.pdf").waitFor();
});

test("An upload offers no Replace for a file that Documents published meanwhile", { timeout: 60_000 }, async (t) => {
  const { page, row, status, documents } = await openLibrary(t, ["a.pdf"]);
  documents.push({ working_copy_uri: `${FOLDER}/a.pdf`, doc_did: "did:key:a", latest_published_cid: "bafya" });
  await page.locator("#file-input").setInputFiles([{ name: "a.pdf", mimeType: "application/pdf", buffer: Buffer.from("scan") }]);
  const buttons = page.locator("#dialog button");
  await buttons.filter({ hasText: "Keep both" }).waitFor();
  // The question stands at once, and Replace waits for what Documents says.
  await page.locator("#dialog").filter({ hasText: "A shared file cannot be replaced" }).waitFor();
  assert.equal(await buttons.filter({ hasText: "Replace" }).count(), 0);
  await buttons.filter({ hasText: "Keep both" }).click();
  await status.filter({ hasText: "Uploaded 1 file." }).waitFor();
  await row("a 2.pdf").waitFor();
});

test("A photo over 8 MB opens, and a text that is too long names what helps", { timeout: 60_000 }, async (t) => {
  const { page, row, status, requests } = await openLibrary(t, [
    { name: "photo.png", mime: "image/png", size: 9 * 1024 * 1024 },
    { name: "book.txt", mime: "text/plain", size: 2 * 1024 * 1024 },
  ]);
  await row("photo.png").dblclick();
  await status.filter({ hasText: "Previewing photo.png." }).waitFor();
  const picture = page.locator(".preview-frame img");
  await picture.waitFor();
  assert.equal(await picture.evaluate(async (image) => { await image.decode(); return image.naturalWidth; }), 1);
  assert.deepEqual(requests.filter(({ op }) => op === "read"), [], "a large file is not read in one answer");
  await page.locator("[data-dialog-close]").click();
  await row("book.txt").dblclick();
  await status.filter({ hasText: "book.txt is too large to show here. Download it to read it." }).waitFor();
});
