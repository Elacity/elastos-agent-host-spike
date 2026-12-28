// Presses in Library that overlap, in every order of the presses and of the answers.
// Previews have an order: the window that was asked for last is the one that stands
// there, never over an open question. Empty Trash, upload and Copy link have none: each
// press asks, and says what came of it. A question that comes late waits for its turn.
import assert from "node:assert/strict";
import test, { after, before } from "node:test";
import { LIBRARY_DOCUMENTS, json, openAppPages, openLibraryPage } from "./lib/app-page-fixture.mjs";

let pages;
before(async () => { pages = await openAppPages(); });
after(() => pages?.close());

const TRASH = "localhost://Users/fixture/.Trash", BETA = `${LIBRARY_DOCUMENTS}/Beta Folder`, ALBUM = "localhost://Users/fixture/Album";
const object = (uri, kind = "directory", name = uri.split("/").at(-1)) =>
  ({ schema: "elastos.library.object/v1", uri, name, kind, mime: "text/plain", size: 1, revision: `rev:${name}`, metadata: {}, viewers: [], capabilities: ["open", "properties", "trash"] });

// What each press waits for, and what stands there when its answer counts.
const WAITS = {
  photo: { asks: "read", stands: /Text of Alpha/ },
  "other photo": { asks: "read", stands: /Text of Gamma/ },
  properties: { asks: "stat", stands: /Documents properties/ },
  folder: { asks: "list", stands: null },
  // The files of this one go to a folder that Library has to list first.
  dropped: { asks: "list", stands: /scan\.pdf.* is already there/s },
  // These ask at once. Home only adds to what the question says.
  "empty Trash": { asks: "stat", stands: /Empty Trash\?/, says: /old\.txt/ },
  upload: { asks: "summary", stands: /Alpha\.txt.* is already there/s, says: /Replace moves the old file to Trash/ },
};

/** Library in which the answer to each press waits for `answer(press)`. */
async function open(query = "", held = []) {
  // "again" is the second press of the same button.
  const holds = new Map(), again = (press) => `${press} again`;
  const home = { trash: ["old.txt"], album: ["scan.pdf"], saved: [] };
  const hold = (press) => {
    const it = {};
    it.asked = new Promise((done) => { it.ask = () => { it.used = true; done(); }; });
    it.answered = new Promise((done) => { it.answer = done; });
    holds.set(press, it);
  };
  held.forEach(hold);
  const wait = async (press) => {
    const it = holds.get(press)?.used && holds.get(again(press)) || holds.get(press);
    it?.ask();
    await it?.answered;
  };
  const library = await openLibraryPage(pages, { query, before: async (page) => {
    await page.route("**/api/provider/documents/summary", async (route) => {
      await wait(holds.has("start") ? "start" : "upload");
      await json(route, { status: "ok", data: { documents: [] } });
    });
    await page.route("**/api/provider/object/*", async (route) => {
      const address = new URL(route.request().url()), operation = address.pathname.split("/").at(-1);
      const say = (data) => json(route, { status: "ok", data });
      if (operation === "upload") {
        const uri = address.searchParams.get("uri");
        home.saved.push([uri, route.request().postData()]);
        if (uri.startsWith(ALBUM)) home.album.push(uri.split("/").at(-1));
        return say({ object: object(uri, "file") });
      }
      const { uri, if_revision } = route.request().postDataJSON() || {};
      const trash = { ...object(TRASH), revision: `rev:${home.trash.join()}` };
      if (operation === "empty_trash") {
        const stale = if_revision !== trash.revision, count = home.trash.length;
        if (!stale) home.trash = [];
        await wait("yes");
        return stale ? json(route, { status: "error", code: "stale_revision", message: "changed" }) : say({ deleted_count: count, kept: [] });
      }
      if (operation === "roots") {
        return say({ roots: [["documents", "Documents", LIBRARY_DOCUMENTS], ["trash", "Trash", TRASH], ["beta", "Beta Folder", BETA], ["album", "Album", ALBUM]].map(([id, label, uri]) =>
          ({ schema: "elastos.library.root/v1", id, label, uri, kind: "directory", metadata: { empty: false } })) });
      }
      if (operation === "stat") {
        await wait(uri === TRASH ? "empty Trash" : "properties");
        return say({ object: uri === TRASH ? { ...object(TRASH), revision: `rev:${home.trash.join()}` } : object(uri) });
      }
      if (operation === "read") {
        const name = uri.split("/").at(-1).replace(".txt", "");
        await wait(name === "Alpha" ? "photo" : "other photo");
        return say({ data: Buffer.from(`Text of ${name}`).toString("base64"), object: { mime: "text/plain" } });
      }
      if (operation === "list" && [TRASH, BETA, ALBUM].includes(uri)) {
        if (uri !== TRASH) await wait(uri === BETA ? "folder" : "dropped");
        const names = uri === TRASH ? home.trash : uri === ALBUM ? home.album : [];
        // Another window adds this one right after the listing.
        if (uri === TRASH && home.next) [home.trash, home.next] = [[...home.trash, home.next], ""];
        return say({ uri, objects: names.map((name) => object(`${uri}/${name}`, "file")), object: object(uri) });
      }
      return route.fallback();
    });
  } });
  const { page, item } = library, dialog = page.locator("#dialog");
  const menu = (name) => page.locator("#context-menu .menu-item").filter({ hasText: name }).last();
  const drop = async (text) => {
    const dataTransfer = await page.evaluateHandle((text) => {
      const files = new DataTransfer();
      files.items.add(new File([text], "scan.pdf", { type: "text/plain" }));
      return files;
    }, text);
    await page.locator(".place").filter({ hasText: "Album" }).dispatchEvent("drop", { dataTransfer });
  };
  const presses = {
    photo: () => item("Alpha.txt").dblclick(),
    "other photo": () => item("Gamma.txt").dblclick(),
    properties: async () => { await page.locator("#more-button").click(); await menu("Properties").click(); },
    "empty Trash": async () => { await page.locator(".place").filter({ hasText: "Trash" }).click({ button: "right" }); await menu("Empty Trash").click(); },
    upload: () => page.locator("#file-input").setInputFiles({ name: "Alpha.txt", mimeType: "text/plain", buffer: Buffer.from("new") }),
    dropped: drop,
    folder: () => item("Beta Folder").dblclick(),
  };
  return { ...library, dialog, home, status: page.locator("#status-text"), holds, hold, menu,
    say: (name) => dialog.locator("button").filter({ hasText: name }).last().click(),
    async press(name, ...what) {
      hold(name);
      await presses[name](...what);
      await holds.get(name).asked;
    },
    async pressAgain(name, ...what) {
      // A second tap by habit, sooner than this, is no second press.
      await page.waitForTimeout(600);
      hold(again(name));
      await presses[name](...what);
      await holds.get(again(name)).asked;
      return again(name);
    },
    async answer(name) {
      const { asks } = WAITS[name.replace(/ again$/, "")] || { asks: name === "yes" ? "empty_trash" : "summary" };
      const came = page.waitForResponse((response) => response.url().endsWith(`/${asks}`));
      holds.get(name).answer();
      await (await came).finished();
      // The window of a preview is a file of its own, and comes from this computer.
      await page.evaluate(() => new Promise((done) => setTimeout(() => requestAnimationFrame(() => requestAnimationFrame(done)), 60)));
    } };
}

async function stands({ dialog, page }, name, why, text = WAITS[name].stands) {
  if (text) {
    await dialog.filter({ hasText: text }).waitFor({ timeout: 10_000 }).catch(() => {});
    assert.match(await dialog.isVisible() ? await dialog.innerText() : "no window", text, why);
  } else {
    assert.equal(await dialog.isVisible(), false, why);
    assert.equal(await page.locator(".crumb-current").innerText(), "Beta Folder", why);
  }
}

const previews = ["photo", "other photo", "properties", "folder"];
for (const first of previews) test(`${first}, and then something else`, { timeout: 240_000 }, async () => {
  for (const second of [...previews, "empty Trash", "upload"]) {
    // The files of a folder that is being left are not there to be pressed, and a file
    // that is added there meets no name yet. The same press twice has its own test below.
    if (second === first || first === "folder" && /photo|upload/.test(second)) continue;
    const { says } = WAITS[second];
    for (const answers of [[first, second], [second, first]]) {
      const why = `${first}, then ${second}; ${answers[0]} is answered first`;
      const library = await open();
      await library.press(first);
      await library.press(second);
      if (says) await stands(library, second, `${why}: it stands at once`);
      await library.answer(answers[0]);
      if (answers[0] === first && first !== "folder" && !says) assert.equal(await library.dialog.isVisible(), false, `${why}: it does not stand there on the way`);
      if (says) await stands(library, second, why);
      await library.answer(answers[1]);
      // A folder that was pressed first is open behind the window.
      if (first === "folder") assert.equal(await library.page.locator(".crumb-current").innerText(), "Beta Folder", why);
      if (second === "properties" && first === "folder") {
        await library.dialog.filter({ hasText: "Beta Folder properties" }).waitFor();
      } else await stands(library, second, why);
      if (says) {
        await stands(library, second, why, says);
        // The question was the later one, so nothing comes after it either.
        await library.say("Cancel");
        assert.equal(await library.dialog.isVisible(), false, why);
      }
      await library.context.close();
    }
  }
});

// A folder has a test of its own: while it opens, its row is gone and its place asks nothing.
for (const press of ["photo", "other photo", "properties"]) test(`${press}, twice`, { timeout: 60_000 }, async () => {
  for (const late of [false, true]) {
    const library = await open();
    await library.press(press);
    const second = await library.pressAgain(press);
    for (const name of late ? [second, press] : [press, second]) await library.answer(name);
    await stands(library, press, `${press} twice, late: ${late}`);
    await library.context.close();
  }
});

test("folder, twice", { timeout: 60_000 }, async () => {
  const library = await open();
  await library.press("folder");
  await library.page.locator(".place").filter({ hasText: "Beta Folder" }).click();
  await library.answer("folder");
  await stands(library, "folder", "one answer opens it");
  assert.equal(await library.status.textContent(), "", "it loads no more");
  await library.context.close();
});

test("a question that comes late is asked in its turn, and stands over no window", { timeout: 240_000 }, async () => {
  for (const other of ["photo", "properties", "folder"]) for (const presses of [["dropped", other], [other, "dropped"]]) for (const answers of [presses, [...presses].reverse()]) {
    const why = `${presses.join(", then ")}; ${answers[0]} is answered first`;
    const library = await open();
    for (const press of presses) await library.press(press, "invoice");
    for (const name of answers) await library.answer(name);
    // The window that came first stands until it is closed.
    if (other !== "folder" && answers[0] === other) {
      await stands(library, other, why);
      await library.page.keyboard.press("Escape");
    }
    await stands(library, "dropped", why);
    await library.say("Keep both");
    await library.status.filter({ hasText: "Uploaded 1 file." }).waitFor();
    assert.deepEqual(library.home.saved, [[`${ALBUM}/scan 2.pdf`, "invoice"]], why);
    assert.equal(await library.dialog.isVisible(), false, why);
    await library.context.close();
  }
});

test("a question that comes late takes no other question away", { timeout: 60_000 }, async () => {
  const library = await open();
  const { context, dialog, home, item, menu, page, status } = library;
  await library.press("dropped", "invoice");
  await item("Gamma.txt").click({ button: "right" });
  await menu("Share with contacts").click();
  await library.answer("dropped");
  await page.waitForTimeout(400);
  assert.match(await dialog.innerText(), /Share .*Gamma\.txt.* with your contacts\?/s);
  assert.deepEqual(home.saved, []);
  await library.say("Cancel");
  await stands(library, "dropped", "it has its turn");
  await library.say("Cancel");
  await status.filter({ hasText: "Nothing was uploaded." }).waitFor();
  assert.deepEqual(home.saved, []);
  await context.close();
});

test("an Empty Trash that Home refuses late denies nothing that a later press has done", { timeout: 120_000 }, async () => {
  for (const refused of ["while the later question stands", "after the later yes"]) {
    const library = await open();
    const { context, dialog, home, page, status } = library;
    const lines = [];
    await page.exposeFunction("lineSaid", (text) => lines.push(text));
    await page.evaluate(() => new MutationObserver(() => window.lineSaid(document.querySelector("#status-text").textContent)).observe(document.querySelector("#status-text"), { childList: true }));
    await library.press("empty Trash");
    await library.answer("empty Trash");
    await stands(library, "empty Trash", refused, /1 item \(old\.txt\)/);
    // Another window adds a file before the yes is at Home.
    home.trash.push("work.txt");
    library.hold("yes");
    await library.say("Empty Trash");
    await library.holds.get("yes").asked;
    library.hold("yes again");
    library.holds.get("yes again").answer();
    const second = await library.pressAgain("empty Trash");
    if (refused === "while the later question stands") await library.answer("yes");
    await library.answer(second);
    await stands(library, "empty Trash", refused, /Empty Trash\?.*2 items \(old\.txt, work\.txt\)/s);
    await library.say("Empty Trash");
    if (refused === "after the later yes") {
      await status.filter({ hasText: "Emptied Trash (2 items)." }).waitFor();
      await library.answer("yes");
    }
    // The earlier press looks again, and finds nothing more.
    await status.filter({ hasText: "Trash is empty." }).waitFor();
    assert.equal(await dialog.isVisible(), false, refused);
    assert.deepEqual(home.trash, [], refused);
    assert.deepEqual(lines.filter((line) => /Trash/.test(line)), ["Emptied Trash (2 items).", "Trash is empty."], refused);
    await context.close();
  }
});

test("an earlier Empty Trash that finds nothing more says nothing over what came into the open Trash since", { timeout: 60_000 }, async () => {
  const library = await open();
  const { context, dialog, home, item, page, status } = library;
  await page.locator(".place").filter({ hasText: "Trash" }).click();
  await item("old.txt").waitFor();
  await library.press("empty Trash");
  await library.answer("empty Trash");
  await stands(library, "empty Trash", "the first press", /1 item \(old\.txt\)/);
  home.trash = [...home.trash, "work.txt"];
  library.hold("yes");
  await library.say("Empty Trash");
  await library.holds.get("yes").asked;
  library.hold("yes again");
  library.holds.get("yes again").answer();
  const second = await library.pressAgain("empty Trash");
  await library.answer("yes");
  await library.answer(second);
  await stands(library, "empty Trash", "the second press", /2 items \(old\.txt, work\.txt\)/);
  // The earlier press looks again when the later one has said what it did.
  library.hold(second);
  await library.say("Empty Trash");
  await status.filter({ hasText: "Emptied Trash (2 items)." }).waitFor();
  await library.holds.get(second).asked;
  home.next = "new.txt";
  await library.answer(second);
  await item("new.txt").waitFor();
  await page.waitForTimeout(400);
  assert.equal(await status.textContent(), "", "Trash is not empty, and nothing says so");
  assert.equal(await dialog.isVisible(), false);
  assert.deepEqual(home.trash, ["new.txt"]);
  await context.close();
});

test("two different files of one name are both asked about, and both are kept", { timeout: 120_000 }, async () => {
  for (const steps of ["second yes first yes", "second first yes yes", "first second yes yes"]) {
    const library = await open();
    const { context, dialog, home, page, status } = library;
    await library.press("dropped", "invoice");
    const second = await library.pressAgain("dropped", "receipt");
    let kept = 0;
    for (const step of steps.split(" ")) {
      if (step === "yes") {
        await stands(library, "dropped", steps);
        await library.say("Keep both");
        kept += 1;
        for (let turn = 0; home.saved.length < kept && turn < 500; turn += 1) await page.waitForTimeout(20);
      } else await library.answer(step === "first" ? "dropped" : second);
    }
    await status.filter({ hasText: "Uploaded 1 file." }).waitFor();
    assert.deepEqual(home.saved.map(([uri]) => uri), [`${ALBUM}/scan 2.pdf`, `${ALBUM}/scan 3.pdf`], steps);
    assert.deepEqual(home.saved.map(([, text]) => text), steps.startsWith("first") ? ["invoice", "receipt"] : ["receipt", "invoice"], steps);
    assert.equal(await dialog.isVisible(), false, steps);
    assert.equal(await page.locator(".upload-row").filter({ hasText: "Not uploaded" }).count(), 0, steps);
    await context.close();
  }
});

test("a file of the open folder that is chosen twice is asked about at once, both times", { timeout: 60_000 }, async () => {
  const library = await open();
  const { context, home, status } = library;
  for (const press of ["upload", "upload again"]) {
    if (press === "upload") await library.press(press);
    else await library.pressAgain("upload");
    await stands(library, "upload", press);
    // Keep both needs nothing from Home. Replace waits for it.
    const [replace] = await library.dialog.locator("button").filter({ hasText: "Replace" }).all();
    assert.equal(await replace.isDisabled(), true, press);
    await library.answer(press);
    assert.equal(await replace.isDisabled(), false, press);
    const saved = library.page.waitForResponse((response) => response.url().includes("/object/upload?"));
    await library.say("Keep both");
    await saved;
  }
  await status.filter({ hasText: "Uploaded 1 file." }).waitFor();
  assert.equal(home.saved.length, 2);
  await context.close();
});

test("what Library was opened with gives way to every press, whichever answer comes first", { timeout: 240_000 }, async () => {
  const start = `&uri=${encodeURIComponent(LIBRARY_DOCUMENTS)}&objectUri=${encodeURIComponent(`${LIBRARY_DOCUMENTS}/Gamma.txt`)}&action=properties`;
  // Alone it opens.
  const alone = await open(start, ["start"]);
  await alone.holds.get("start").asked;
  assert.equal(await alone.dialog.isVisible(), false);
  await alone.answer("start");
  await alone.dialog.filter({ hasText: "Gamma.txt properties" }).waitFor();
  await alone.context.close();
  for (const press of ["photo", "properties", "empty Trash", "folder"]) for (const answers of [["start", press], [press, "start"]]) {
    const why = `Properties at the start, then ${press}; ${answers[0]} is answered first`;
    const library = await open(start, ["start"]);
    await library.holds.get("start").asked;
    await library.press(press);
    for (const name of answers) await library.answer(name);
    await stands(library, press, why, WAITS[press].says);
    assert.doesNotMatch(await library.dialog.innerText(), /Gamma\.txt properties/, why);
    await library.context.close();
  }
});

test("what the person has chosen while Library opens stays chosen", { timeout: 60_000 }, async () => {
  const library = await open(`&uri=${encodeURIComponent(LIBRARY_DOCUMENTS)}&objectUri=${encodeURIComponent(`${LIBRARY_DOCUMENTS}/Gamma.txt`)}`, ["start"]);
  await library.holds.get("start").asked;
  await library.item("Alpha.txt").click();
  await library.answer("start");
  assert.equal(await library.item("Alpha.txt").getAttribute("aria-selected"), "true");
  assert.equal(await library.item("Gamma.txt").getAttribute("aria-selected"), "false");
  await library.context.close();
});

test("a folder and a file opened together: the file comes after the folder, or the question that was asked meanwhile", { timeout: 60_000 }, async () => {
  for (const asks of [false, true]) {
    const library = await open();
    const { dialog, item, page } = library;
    await item("Beta Folder").click();
    await item("Alpha.txt").click({ modifiers: ["Shift"] });
    let read = false;
    page.on("request", (request) => { read ||= request.url().endsWith("/object/read"); });
    library.hold("folder");
    await page.keyboard.press("Enter");
    await library.holds.get("folder").asked;
    if (asks) await library.press("empty Trash");
    await library.answer("folder");
    if (asks) await library.answer("empty Trash");
    await stands(library, asks ? "empty Trash" : "photo", `asked meanwhile: ${asks}`);
    assert.equal(read, !asks);
    await library.context.close();
  }
});
