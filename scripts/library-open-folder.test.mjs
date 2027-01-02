import { pageFolder } from "./lib/app-page-folder.mjs";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createServer } from "./lib/stand-in.mjs";
import { extname } from "node:path";
import test from "node:test";
import { requireProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";

// What a person sees and does in one open folder. The Library page is the real
// one; only Home's answers are a fixture. One window stands in a sandboxed frame,
// as in Home. Two stand in plain ones: a test's mouse drags between no others.
const options = { timeout: 60000 };
const capsules = new URL("../capsules/", import.meta.url);
const types = { ".css": "text/css", ".html": "text/html", ".js": "text/javascript", ".svg": "image/svg+xml", ".png": "image/png" };
const me = "localhost://Users/me";
const documents = `${me}/Documents`;
const pictures = `${me}/Pictures`;
const roots = [["documents", "Documents"], ["pictures", "Pictures"], ["trash", "Trash", ".Trash"]]
  .map(([id, label, folder = label]) => ({ id, label, uri: `${me}/${folder}`, kind: "directory" }));

const item = (folder, name, kind = "file") => ({
  schema: "elastos.library.object/v1", uri: `${folder}/${name}`, name, kind,
  mime: kind === "directory" ? "inode/directory" : "text/plain", size: 1, created_at: 1, modified_at: 1,
  revision: `rev:${name}`, viewers: [], capabilities: ["open", "rename", "move", "copy", "trash", "properties"],
});

/** One Home with these folders, and `windows` Library windows beside each other. A `closed` folder does not answer. */
async function openLibrary(t, folders, { windows = 1, closed = [] } = {}) {
  const home = { folders, asked: [], closed: new Set(closed), streams: new Set() };
  const headers = { "access-control-allow-origin": "*", "access-control-allow-headers": "content-type,x-elastos-home-token", "cache-control": "no-store" };
  const server = createServer(async (request, response) => {
    const send = (status, type, body) => response.writeHead(status, { ...headers, "content-type": type }).end(body);
    const json = (status, value) => send(status, "application/json", JSON.stringify(value));
    const { pathname } = new URL(request.url, "http://localhost");
    if (request.method === "OPTIONS") return send(204, "text/plain", "");
    if (pathname === "/") {
      return send(200, "text/html", `<!doctype html><body style="margin:0;display:flex">${`<iframe src="/apps/library/#home_token=t"
        ${windows > 1 ? "" : 'sandbox="allow-downloads allow-forms allow-modals allow-pointer-lock allow-scripts"'}
        style="border:0;width:700px;height:600px"></iframe>`.repeat(windows)}`);
    }
    if (pathname === "/api/provider/object/events/stream") {
      home.streams.add(response);
      response.on("close", () => home.streams.delete(response));
      return response.writeHead(200, { ...headers, "content-type": "text/event-stream" }).write(": open\n\n");
    }
    const op = /^\/api\/provider\/object\/([a-z_]+)$/.exec(pathname)?.[1];
    if (op) {
      let body = "";
      for await (const part of request) body += part;
      const payload = JSON.parse(body || "{}");
      if (op === "roots") return json(200, { status: "ok", data: { roots } });
      if (op === "list") {
        if (home.closed.has(payload.uri)) return json(200, { status: "error", message: "This folder does not answer." });
        return json(200, { status: "ok", data: { uri: payload.uri, objects: home.folders[payload.uri] || [] } });
      }
      home.asked.push([op, payload.uri || payload.parent_uri, payload.name || payload.target_parent_uri || ""]);
      return json(200, { status: "ok", data: {} });
    }
    try {
      const [, app, file] = /^\/apps\/([a-z-]+)\/(.*)$/.exec(pathname);
      return send(200, types[extname(file || "index.html")] || "application/octet-stream",
        await readFile(new URL(`../${pageFolder(app)}/${file || "index.html"}`, capsules)));
    } catch {
      return send(404, "text/plain", "");
    }
  });
  await new Promise((ready) => server.listen(0, "127.0.0.1", ready));
  t.after(() => { server.closeAllConnections(); server.close(); });
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());
  const page = await browser.newPage({ viewport: { width: 1420, height: 620 } });
  page.setDefaultTimeout(10000);
  const errors = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  await page.goto(`http://127.0.0.1:${server.address().port}/`);
  const view = (index) => {
    const library = page.frameLocator("iframe").nth(index);
    return {
      library,
      place: (label) => library.locator(".place", { hasText: label }),
      file: (name) => library.locator(".item").filter({ has: page.locator(`.item-name[title="${name}"]`) }),
      names: () => library.locator(".item-name").allInnerTexts(),
      count: (text) => library.locator("#footer-left", { hasText: text }).waitFor(),
    };
  };
  await view(windows - 1).library.locator(".item").first().waitFor();
  // A window hears of a change once it listens, and it can show its first list before that.
  const late = Date.now() + 10000;
  while (home.streams.size < windows) {
    assert.ok(Date.now() < late, `${home.streams.size} of ${windows} windows listen for changes`);
    await new Promise((next) => { setTimeout(next, 10); });
  }
  return {
    home, page, view, errors,
    /** Another program changed the folder, and Home tells its open pages. */
    async change(folder, objects) {
      home.folders[folder] = objects;
      const events = JSON.stringify({ schema: "elastos.library.events/v1", events: [{ uri: objects.at(-1).uri }] });
      for (const stream of home.streams) stream.write(`event: library-events\ndata: ${events}\n\n`);
    },
  };
}

test("files dragged into a second Library window move nothing that is selected there", options, async (t) => {
  const list = [item(documents, "Album", "directory"), item(documents, "x.txt"), item(documents, "y.txt")];
  const { home, page, view, errors } = await openLibrary(t, { [documents]: list }, { windows: 2 });
  const [first, second] = [view(0), view(1)];
  const drag = async (from, to) => {
    await from.hover();
    await page.mouse.down();
    const { x, y, width, height } = await to.boundingBox();
    await page.mouse.move(x + width / 2 - 8, y + height / 2, { steps: 4 });
    await page.mouse.move(x + width / 2, y + height / 2);
    await page.mouse.up();
  };
  for (const place of [second.file("Album"), second.place("Trash")]) {
    await second.file("y.txt").click();
    await drag(first.file("x.txt"), place);
  }
  // The same folder takes a file of its own window.
  await Promise.all([page.waitForResponse(/\/object\/move$/), drag(second.file("y.txt"), second.file("Album"))]);
  assert.deepEqual(home.asked, [["move", `${documents}/y.txt`, `${documents}/Album`]]);
  assert.deepEqual(errors, []);
});

test("a folder that cannot be opened shows no files of the folder before it", options, async (t) => {
  const { home, page, view, errors } = await openLibrary(t,
    { [documents]: [item(documents, "x.txt")], [pictures]: [item(pictures, "sea.jpg")] }, { closed: [pictures] });
  const { library, place, file, names } = view(0);
  await file("x.txt").click();
  await place("Pictures").click();
  await library.getByRole("heading", { name: "This folder could not be opened" }).waitFor();
  assert.equal(await library.locator(".crumb-current").innerText(), "Pictures");
  assert.deepEqual(await names(), []);
  await library.locator("#content").press("Delete");
  home.closed.clear();
  await library.getByRole("button", { name: "More" }).click();
  await library.getByRole("button", { name: "Refresh" }).click();
  await file("sea.jpg").waitFor();
  assert.deepEqual(await names(), ["sea.jpg"]);
  await place("Documents").click();
  await file("x.txt").waitFor();
  assert.deepEqual(home.asked, []);
  assert.deepEqual(errors, []);
});

test("a folder that opens at last does not go on saying that it did not", options, async (t) => {
  const { home, view, errors, change } = await openLibrary(t,
    { [documents]: [item(documents, "x.txt")], [pictures]: [] }, { closed: [pictures] });
  const { library, place, file } = view(0);
  const status = library.locator("#status-text");
  await place("Pictures").click();
  await library.getByRole("heading", { name: "This folder could not be opened" }).waitFor();
  const refusal = await status.innerText();
  assert.notEqual(refusal, "");
  home.closed.clear();
  await change(pictures, [item(pictures, "sea.jpg"), item(pictures, "sun.jpg")]);
  await file("sun.jpg").waitFor();
  assert.notEqual(await status.innerText(), refusal, "the folder is open now");
  assert.deepEqual(errors, []);
});

test("a change in the folder leaves a name field alone while the person types", options, async (t) => {
  const list = [item(documents, "x.txt")];
  const { home, page, view, errors, change } = await openLibrary(t, { [documents]: list });
  const { library, file, names, count } = view(0);
  const field = library.locator(".rename-input");
  await file("x.txt").click();
  await page.keyboard.press("F2");
  await page.keyboard.type("holi");
  await change(documents, [...list, item(documents, "second.txt")]);
  await count("2 items");
  // A name is typed before its ending, which stays, and so does the place in it.
  assert.equal(await field.inputValue(), "holi.txt");
  await page.keyboard.type("day");
  await Promise.all([page.waitForResponse(/\/object\/rename$/), page.keyboard.press("Enter")]);
  assert.deepEqual(home.asked, [["rename", `${documents}/x.txt`, "holiday.txt"]]);
  await file("second.txt").waitFor();

  await library.locator("#content").click({ button: "right", position: { x: 300, y: 180 } });
  await library.getByRole("button", { name: "New" }).hover();
  await library.getByRole("button", { name: "Folder", exact: true }).click();
  await field.waitFor();
  await page.keyboard.type("Trip");
  await change(documents, [...list, item(documents, "second.txt"), item(documents, "third.txt")]);
  await count("3 items");
  assert.equal(await field.inputValue(), "Trip");
  await page.keyboard.press("Escape");
  await file("third.txt").waitFor();
  assert.deepEqual(await names(), ["second.txt", "third.txt", "x.txt"]);
  assert.equal(home.asked.length, 1, "Escape makes no folder");
  assert.deepEqual(errors, []);
});
