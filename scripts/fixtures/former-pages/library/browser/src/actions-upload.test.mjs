import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

import { createLibraryActions } from "./actions.js";
import { createLibraryUploads } from "./uploads.js";
import { homeErrorText } from "./model.js";

// The status line of the page itself, out of app.js.
function pageStatusLine() {
  const source = readFileSync(new URL("./app.js", import.meta.url), "utf8");
  const names = ["setStatus", "showError"];
  const functions = names.map((name) => source.match(new RegExp(`^    function ${name}\\([^]*?^    }$`, "m"))[0]);
  const line = { textContent: "", classList: { toggle() {} } };
  const made = new Function("elements", "homeErrorText", "console", `${functions.join("\n")}\nreturn { ${names} };`)(
    { statusText: line }, homeErrorText, { error() {} });
  return { ...made, text: () => line.textContent };
}

function createUploadHarness(t, { openTarget, objects = [], listings = {}, list = (uri) => listings[uri] || [], answer = "", refused = "", said = () => {}, published = async () => [] } = {}) {
  const timers = [];
  const asked = [];
  const ops = [];
  const previousWindow = globalThis.window;
  globalThis.window = {
    setTimeout(callback) {
      timers.push(callback);
    },
  };
  t.after(() => {
    if (previousWindow === undefined) delete globalThis.window;
    else globalThis.window = previousWindow;
  });

  const state = {
    currentUri: "localhost://Users/test/Documents",
    objects,
    roots: [{ id: "documents", uri: "localhost://Users/test/Documents" }],
    uploads: [],
  };
  const calls = [];
  const statuses = [];
  let readOnly = false;
  let refreshCount = 0;
  let refreshError = null;
  let refusedOp = "";
  let refusedWith;
  const actions = createLibraryActions({
    state, openTarget,
    whileAwaited: (_saying, work) => work(),
    askSameName: async (there, checked) => {
      asked.push(there.map((object) => object.name));
      return typeof answer === "function" ? answer(there, await checked) : answer;
    },
    async documentsApi(op) {
      assert.equal(op, "summary");
      return { documents: await published() };
    },
    currentFolderReadOnly: () => readOnly,
    async providerApi(op, payload) {
      if (op === "list") return { objects: await list(payload.uri) };
      if (op === refusedOp) {
        const refusal = refusedWith(payload);
        if (refusal) throw refusal;
      }
      ops.push([op, payload]);
      if (refused && payload.uri.endsWith(refused)) throw Object.assign(new Error("Home cannot open it"), { refused: true });
      return {};
    },
    renderUploads() {},
    setStatus(status) {
      statuses.push(status);
      said(status);
    },
    setUploadProgress(id, patch) {
      const upload = state.uploads.find((entry) => entry.id === id);
      if (upload) Object.assign(upload, patch);
    },
    async loadCurrentFolder() {
      refreshCount += 1;
      if (refreshError) throw refreshError;
    },
    uploadObject(request) {
      return new Promise((resolve, reject) => {
        // Home names the file that it saved.
        calls.push({ ...request, resolve: (...answer) => resolve(answer.length ? answer[0] : saved(request.uri)), reject });
      });
    },
  });
  return {
    actions,
    asked,
    calls,
    ops,
    state,
    statuses,
    timers,
    refreshCount: () => refreshCount,
    setReadOnly(value) {
      readOnly = value;
    },
    setRefreshError(error) {
      refreshError = error;
    },
    refuse(op, how = () => new Error(`${op} refused`)) {
      refusedOp = op;
      refusedWith = how;
    },
  };
}

const nextTurn = () => new Promise((resolve) => setImmediate(resolve));
const file = (name) => ({ name, size: 1000, type: "text/plain" });

test("Library keeps an upload batch bound to the folder chosen at start", async (t) => {
  const harness = createUploadHarness(t);
  const files = [file("first.txt"), file("second.txt")];
  const result = harness.actions.uploadFiles(files);

  assert.equal(harness.calls[0].uri, "localhost://Users/test/Documents/first.txt");
  harness.state.currentUri = "localhost://WebSpaces/ReadOnly";
  harness.setReadOnly(true);
  harness.calls[0].resolve();
  await nextTurn();

  assert.equal(harness.calls[1].uri, "localhost://Users/test/Documents/second.txt");
  assert.equal(harness.calls[1].file, files[1]);
  assert.equal(harness.calls[1].mime, "text/plain");
  harness.calls[1].resolve();
  await result;

  assert.equal(harness.refreshCount(), 1);
  assert.deepEqual(harness.state.uploads.map((upload) => upload.status), ["Complete", "Complete"]);
  harness.timers[0]();
  assert.deepEqual(harness.state.uploads, []);
});

test("Library keeps overlapping upload batches and their cleanup independent", async (t) => {
  const harness = createUploadHarness(t);
  const first = harness.actions.uploadFiles([file("first.txt"), file("second.txt")]);
  harness.state.currentUri = "localhost://Users/test/Desktop";
  const second = harness.actions.uploadFiles([file("third.txt")]);

  assert.equal(harness.state.uploads.length, 3);
  assert.equal(new Set(harness.state.uploads.map((upload) => upload.id)).size, 3);
  const rows = [...harness.state.uploads];
  harness.calls[0].onProgress(0.5);
  harness.calls[1].onProgress(0.25);
  assert.deepEqual(rows.map((row) => row.progress), [50, 0, 25]);
  assert.deepEqual(rows.map(row => [row.completed_bytes, row.total_bytes]), [[500, 1000], [0, 1000], [250, 1000]]);

  harness.calls[0].resolve();
  await nextTurn();
  assert.equal(harness.calls[2].uri, "localhost://Users/test/Documents/second.txt");
  assert.equal(harness.calls[1].uri, "localhost://Users/test/Desktop/third.txt");
  harness.calls[1].resolve();
  await second;
  harness.timers.shift()();
  assert.deepEqual(harness.state.uploads, rows.slice(0, 2));
  assert.equal(rows[1].status, "Preparing");

  harness.calls[2].onProgress(0.75);
  assert.equal(rows[1].progress, 75);
  harness.calls[2].resolve();
  await first;
  harness.timers.shift()();
  assert.deepEqual(harness.state.uploads, []);
  assert.equal(harness.calls.length, 3);
  assert.equal(harness.refreshCount(), 2);
});

test("Library preserves an uncertain upload and marks undispatched files as not started", async (t) => {
  const harness = createUploadHarness(t);
  const result = harness.actions.uploadFiles([
    file("completed.txt"),
    file("uncertain.txt"),
    file("pending.txt"),
  ]);
  harness.calls[0].resolve();
  await nextTurn();
  harness.calls[1].onProgress(1);
  const error = new Error("Connection interrupted after dispatch");
  const rejected = assert.rejects(result, (actual) => actual === error);
  harness.calls[1].reject(error);
  await rejected;

  assert.equal(harness.calls.length, 2);
  assert.equal(harness.state.uploads[0].status, "Complete");
  assert.equal(harness.state.uploads[1].status, "Upload not confirmed. Check the destination before retrying.");
  assert.equal(harness.state.uploads[2].status, "Not started");
  assert.equal(harness.state.uploads[2].progress, 0);
  harness.timers.shift()();
  assert.equal(harness.state.uploads.length, 3);

  const later = harness.actions.uploadFiles([file("later.txt")]);
  assert.deepEqual(harness.state.uploads.map((row) => row.name), ["later.txt"]);
  harness.calls[2].resolve();
  await later;
  harness.timers.shift()();
  assert.deepEqual(harness.state.uploads, []);
  assert.equal(harness.calls.length, 3);
});

test("Library retires inactive upload results while preserving a concurrent active batch", async (t) => {
  const harness = createUploadHarness(t);
  const active = harness.actions.uploadFiles([file("active.txt")]);
  const activeRow = harness.state.uploads[0];
  for (let index = 0; index < 5; index += 1) {
    const result = harness.actions.uploadFiles([file(`failed-${index}.txt`), file(`pending-${index}.txt`)]);
    assert.equal(harness.state.uploads.length, 3);
    assert.equal(harness.state.uploads[0], activeRow);
    const rejected = assert.rejects(result, /Upload interrupted/);
    harness.calls.at(-1).reject(new Error("Upload interrupted"));
    await rejected;
    harness.timers.shift()();
    assert.equal(harness.state.uploads.length, 3);
    assert.equal(activeRow.status, "Preparing");
  }
  harness.calls[0].onProgress(0.5);
  assert.equal(activeRow.progress, 50);
  harness.calls[0].resolve();
  await active;
  harness.timers.shift()();
  assert.deepEqual(harness.state.uploads.map((row) => row.name), ["failed-4.txt", "pending-4.txt"]);
});

test("Library preserves existing upload state when a new selection is empty or read-only", async (t) => {
  const harness = createUploadHarness(t);
  const existing = [{ id: "existing", name: "previous.txt", status: "Complete", progress: 100 }];
  harness.state.uploads = existing;
  await harness.actions.uploadFiles([]);
  harness.setReadOnly(true);
  await harness.actions.uploadFiles([file("denied.txt")]);

  assert.equal(harness.state.uploads, existing);
  assert.deepEqual(harness.calls, []);
  assert.deepEqual(harness.statuses, ["This Space is read-only."]);
  assert.deepEqual(harness.timers, []);
});

test("Library reports confirmed uploads separately from a failed folder refresh", async (t) => {
  const harness = createUploadHarness(t);
  harness.setRefreshError(new Error("Folder listing unavailable"));
  const result = harness.actions.uploadFiles([file("saved.txt")]);
  harness.calls[0].resolve();
  await result;

  assert.equal(harness.calls.length, 1);
  assert.equal(harness.state.uploads[0].status, "Complete");
  assert.equal(harness.statuses.at(-1), "Uploaded 1 file. Refresh Library to see the latest items.");
  harness.timers[0]();
  assert.deepEqual(harness.state.uploads, []);
});

test("Library retains an unconfirmed upload after all bytes were sent", async t => {
  const harness = createUploadHarness(t);
  const pending = harness.actions.uploadFiles([file("one.txt")]);
  harness.calls[0].onProgress(1);
  assert.equal(harness.state.uploads[0].completed_bytes, 1000);
  assert.equal(harness.state.uploads[0].status, "Saving");
  harness.calls[0].reject(new Error("server refused upload"));
  await assert.rejects(pending, /server refused upload/);
  harness.timers[0]();
  assert.equal(harness.state.uploads.length, 1);
  assert.equal(harness.state.uploads[0].confirmed, false);
  assert.equal(harness.state.uploads[0].status, "Upload not confirmed. Check the destination before retrying.");
});

const documents = "localhost://Users/test/Documents";
const stored = (name, folder = documents) => ({
  name, uri: `${folder}/${name}`, kind: "file", revision: `rev:${name}`, capabilities: ["trash"],
});

// What Home answers when a file is saved.
const saved = (uri) => ({ object: { uri, revision: `new:${uri.split("/").at(-1)}` } });

// The name that a new file has until the old one is gone.
const UUID = "[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}";
const ownName = (harness, call = 0) => harness.calls[call].uri.split("/").at(-1);

async function finishAll(harness, result) {
  for (let index = 0; index < 10; index += 1) {
    await nextTurn();
    for (const call of harness.calls) call.resolve(saved(call.uri));
  }
  await result;
}

test("An upload asks before it meets a file with the same name", async (t) => {
  const replacing = (own) => [
    ["trash", { uri: `${documents}/Scan.pdf`, if_revision: "rev:Scan.pdf" }],
    ["rename", { uri: `${documents}/${own}`, name: "scan.pdf", if_revision: `new:${own}` }],
  ];
  for (const [answer, wanted, sent, ops] of [
    ["replace", ["scan.pdf", "new.pdf", "scan 2.pdf"], ["", "new.pdf", "scan 2.pdf"], replacing],
    ["both", ["scan 2.pdf", "new.pdf", "scan 3.pdf"], ["scan 2.pdf", "new.pdf", "scan 3.pdf"], () => []],
    ["", [], [], () => []],
  ]) {
    const harness = createUploadHarness(t, { objects: [stored("Scan.pdf"), stored("other.pdf")], answer });
    // Two files with one name can come from one search result.
    const files = [file("scan.pdf"), file("new.pdf"), file("scan.pdf")];
    await finishAll(harness, harness.actions.uploadFiles(files));

    assert.deepEqual(harness.asked, [["Scan.pdf"]], answer);
    const own = answer === "replace" ? ownName(harness) : "";
    if (own) assert.match(own, new RegExp(`^scan ${UUID}\\.pdf$`));
    assert.deepEqual(harness.calls.map((call) => call.uri), sent.map((name) => `${documents}/${name || own}`), answer);
    assert.deepEqual(harness.state.uploads.map((upload) => upload.name), wanted, answer);
    assert.deepEqual(harness.ops, ops(own), answer);
    if (!answer) assert.deepEqual(harness.statuses, ["Nothing was uploaded."]);
  }
});

test("Replace leaves the old file where it is until Home names the new one", async (t) => {
  for (const nothing of [{}, { status: "ok" }, undefined]) {
    const harness = createUploadHarness(t, { objects: [stored("Scan.pdf")], answer: "replace" });
    const uploaded = harness.actions.uploadFiles([file("Scan.pdf")]).then(() => null, (error) => error);
    while (!harness.calls.length) await nextTurn();
    harness.calls[0].resolve(nothing);
    assert.match((await uploaded)?.message, /could not read what Home answered/);
    assert.deepEqual(harness.ops, [], "nothing goes to Trash");
    assert.equal(harness.state.uploads[0].status, "Upload not confirmed. The old file is still there.");
  }
});

test("Library learns which files Documents published before it asks about their names", async (t) => {
  const note = { working_copy_uri: `${documents}/note.md`, doc_did: "did:key:note", latest_published_cid: "cid" };
  // The folder is open and not marked yet, or the files are dropped on it from outside.
  for (const folder of ["", documents]) {
    for (const [published, expected] of [
      [async () => [note], ["did:key:note", true]],
      [async () => [{ ...note, latest_published_cid: "" }], ["", true]],
      [async () => { throw new Error("no answer"); }, ["", false]],
    ]) {
      const met = [];
      const there = [stored("note.md")];
      const harness = createUploadHarness(t, {
        objects: folder ? [] : there, listings: { [documents]: there }, published,
        answer: (objects, checked) => {
          met.push(objects[0].published_document || "", checked);
          return "both";
        },
      });
      if (folder) harness.state.currentUri = "localhost://Users/test";
      await finishAll(harness, harness.actions.uploadFiles([file("note.md")], folder));
      assert.deepEqual(met, expected);
      assert.deepEqual(harness.calls.map((call) => call.uri), [`${documents}/note 2.md`]);
    }
  }
});

test("Replace leaves the old file in its folder until the new one is there", async (t) => {
  const harness = createUploadHarness(t, { objects: [stored("scan.pdf")], answer: "replace" });
  const result = harness.actions.uploadFiles([file("scan.pdf")]);
  await nextTurn();
  harness.calls[0].onProgress(1);
  // A page that ends here has asked Home for nothing but a file under a name of its own.
  assert.match(harness.calls[0].uri, new RegExp(`^${documents}/scan ${UUID}\\.pdf$`));
  assert.deepEqual(harness.ops, []);

  const rejected = assert.rejects(result, /The disk is full/);
  harness.calls[0].reject(new Error("The disk is full"));
  await rejected;
  assert.deepEqual(harness.ops, []);
  assert.equal(harness.state.uploads[0].status, "Upload not confirmed. The old file is still there.");
});

test("Replace takes no answer that does not name the new file and its state", async (t) => {
  // Home takes a blank revision for none, and then renames whatever is there.
  const blank = ["", " ", "\t\n", "\u00a0", "\u0085", null, 5, {}, [" "]].map((revision) => [(uri) => ({ object: { uri, revision } }), false]);
  for (const [answerFor, done] of [[() => ({}), false], [() => ({ object: null }), false], [() => ({ object: {} }), false],
    [(uri) => ({ object: { uri } }), false], [(uri) => ({ object: { revision: saved(uri).object.revision } }), false], ...blank,
    [() => saved(`${documents}/scan.pdf`), false], [() => saved(`${documents}/scan 2.pdf`), false], [saved, true]]) {
    const harness = createUploadHarness(t, { objects: [stored("scan.pdf")], answer: "replace" });
    const result = harness.actions.uploadFiles([file("scan.pdf")]);
    await nextTurn();
    const answer = answerFor(harness.calls[0].uri);
    const ended = done ? result : assert.rejects(result, /Library could not read what Home answered/);
    harness.calls[0].resolve(answer);
    await ended;
    assert.deepEqual(harness.ops.map(([op]) => op), done ? ["trash", "rename"] : [], JSON.stringify(answer));
    assert.equal(harness.state.uploads[0].status, done ? "Complete" : "Upload not confirmed. The old file is still there.");
  }
  // Without an old file there is nothing to lose, and it is still not called complete.
  for (const answer of [{ object: {} }, { object: { uri: `${documents}/new.pdf` } }, { object: { uri: `${documents}/new.pdf`, revision: " " } }]) {
    const harness = createUploadHarness(t);
    const ended = assert.rejects(harness.actions.uploadFiles([file("new.pdf")]), /could not read what Home answered/);
    await nextTurn();
    harness.calls[0].resolve(answer);
    await ended;
    assert.equal(harness.state.uploads[0].status, "Upload not confirmed. Check the destination before retrying.");
  }
});

/** Home's files of one folder, by the rules of library.rs, and windows of Library that work on it. */
function twoWindows(t, files, answers = {}) {
  let count = 0;
  const home = new Map(), trash = [], uri = (name) => `${documents}/${name}`;
  const put = (name, bytes) => home.set(name, { bytes, revision: `rev:${name}:${count += 1}` });
  const refuse = (message, code) => { throw Object.assign(new Error(message), { code, refused: true }); };
  // An upload writes over nothing. The same bytes under the name are the same file: a second try.
  const upload = (name, bytes) => {
    if (home.has(name) && home.get(name).bytes !== bytes) refuse("A file with this name is already there");
    if (!home.has(name)) put(name, bytes);
    return { object: { uri: uri(name), revision: answers.revision ?? home.get(name).revision } };
  };
  // A blank revision counts as none.
  const seen = (name, revision) => {
    if (!home.has(name)) refuse("Not found", "not_found");
    if (revision?.trim() && home.get(name).revision !== revision) refuse("changed", "stale_revision");
    return home.get(name);
  };
  for (const [name, bytes] of Object.entries(files)) put(name, bytes);
  const previousWindow = globalThis.window;
  globalThis.window = { setTimeout() {} };
  t.after(() => { if (previousWindow === undefined) delete globalThis.window; else globalThis.window = previousWindow; });
  const openWindow = (arrives = async () => {}) => {
    const state = { currentUri: documents, roots: [], uploads: [],
      objects: [...home].map(([name, { revision }]) => ({ name, uri: uri(name), kind: "file", revision, capabilities: ["trash"] })) };
    const nameOf = (address) => address.slice(documents.length + 1);
    const actions = createLibraryActions({
      state, whileAwaited: async (_saying, work) => work(), askSameName: async () => "replace", currentFolderReadOnly: () => false,
      renderUploads() {}, setStatus() {}, loadCurrentFolder: async () => {},
      setUploadProgress(id, patch) { Object.assign(state.uploads.find((row) => row.id === id), patch); },
      async uploadObject({ uri: address, file: { bytes } }) {
        await arrives("upload");
        return upload(nameOf(address), bytes);
      },
      async providerApi(op, { uri: address, name, if_revision }) {
        await arrives(op, nameOf(address));
        const from = nameOf(address), it = seen(from, if_revision);
        if (op === "rename" && home.has(name)) refuse("A file with this name is already there");
        home.delete(from);
        if (op === "trash") trash.push(it.bytes);
        else put(name, it.bytes);
        return {};
      },
    });
    return { state, upload: (name, bytes) => actions.uploadFiles([{ name, bytes, size: bytes.length, type: "" }]).catch((error) => error) };
  };
  const there = () => Object.fromEntries([...home].map(([name, { bytes }]) => [name, bytes]));
  return { openWindow, put, there, trash, upload };
}

test("Replace never takes another window's file, though it has the same bytes", async (t) => {
  // The other window saves its own "scan 2.pdf" after Replace, before the upload is at Home.
  const home = twoWindows(t, { "scan.pdf": "old" });
  const here = home.openWindow(async (what) => { if (what === "upload") home.upload("scan 2.pdf", "new"); });
  await here.upload("scan.pdf", "new");
  assert.deepEqual(home.there(), { "scan 2.pdf": "new", "scan.pdf": "new" });
  assert.deepEqual(home.trash, ["old"]);
  assert.equal(here.state.uploads[0].status, "Complete");
});

test("Replace renames nothing after an answer with a blank revision", async (t) => {
  // The other window writes over the new file before it has its name.
  const answers = { revision: " " };
  const home = twoWindows(t, { "scan.pdf": "old" }, answers);
  const here = home.openWindow(async (what, name) => { if (what === "rename") home.put(name, "theirs"); });
  const failed = await here.upload("scan.pdf", "new");
  assert.equal(home.there()["scan.pdf"], "old", "theirs never comes under this name");
  assert.match(failed?.message, /could not read what Home answered/);
  assert.deepEqual(home.trash, []);
  assert.equal(here.state.uploads[0].status, "Upload not confirmed. The old file is still there.");
});

test("Two windows that replace one file at the same time lose nothing", async (t) => {
  const home = twoWindows(t, { "scan.pdf": "old" });
  const windows = [home.openWindow(), home.openWindow()];
  await Promise.all(windows.map((it, index) => it.upload("scan.pdf", `new ${index}`)));
  assert.deepEqual([...Object.values(home.there()), ...home.trash].sort(), ["new 0", "new 1", "old"]);
  assert.equal(windows.filter(({ state }) => state.uploads[0].confirmed).length, 1);
});

test("A file with the longest name can be replaced", async (t) => {
  for (const name of [`${"n".repeat(251)}.pdf`, `${"\u754c".repeat(82)}.tar.gz`, "\u{1f600}".repeat(63), ".env", "a.b c"]) {
    const harness = createUploadHarness(t, { objects: [stored(name)], answer: "replace" });
    await finishAll(harness, harness.actions.uploadFiles([file(name)]));
    assert.ok(Buffer.byteLength(ownName(harness)) <= 255, ownName(harness));
    assert.match(ownName(harness), new RegExp(UUID));
    assert.equal(harness.ops.at(-1)[1].name, name);
    assert.equal(harness.state.uploads[0].status, "Complete");
  }
});

test("A replace that stops after the upload says where both files are", async (t) => {
  for (const [refused, done, where] of [
    ["trash", [], "Look for the old file here and in Trash."],
    ["rename", ["trash"], "The old file is in Trash."],
  ]) {
    const harness = createUploadHarness(t, { objects: [stored("scan.pdf")], answer: "replace" });
    harness.refuse(refused);
    const result = harness.actions.uploadFiles([file("scan.pdf")]);
    await nextTurn();
    const rejected = assert.rejects(result, new RegExp(`${refused} refused`));
    harness.calls[0].resolve();
    await rejected;
    assert.deepEqual(harness.ops.map(([op]) => op), done, refused);
    assert.equal(harness.state.uploads[0].confirmed, false, refused);
    assert.equal(
      harness.state.uploads[0].status,
      `Replace did not finish. The new file is there as "${ownName(harness)}". ${where}`,
    );
  }
});

test("Replace gives the old name only to the file that it uploaded, also after Save again", async (t) => {
  for (const waited of [false, true]) {
    const harness = createUploadHarness(t, { objects: [stored("scan.pdf")], answer: "replace" });
    const changed = Object.assign(new Error("library object revision precondition failed"), { code: "stale_revision", refused: true });
    // Another window saves over the new file before it gets its name.
    harness.refuse("rename", (payload) => payload.if_revision === saved(harness.calls[0].uri).object.revision && changed);
    const result = harness.actions.uploadFiles([file("scan.pdf"), file("next.txt")]);
    await nextTurn();
    const { uri } = harness.calls[0];
    if (waited) {
      harness.calls[0].reject(Object.assign(new Error("full"), { code: "not_enough_space", again: async () => saved(uri) }));
      await nextTurn();
      harness.state.uploads[0].answer(true);
    } else harness.calls[0].resolve(saved(uri));
    await nextTurn();
    harness.calls[1].resolve(saved(`${documents}/next.txt`));
    await result;
    assert.deepEqual(harness.state.uploads.map(({ status }) => status), [
      `Replace did not finish. This file changed. Refresh Library and try again. "${ownName(harness)}" is not what you uploaded any more. The old file is in Trash.`,
      "Complete",
    ]);
    assert.deepEqual(harness.ops.map(([op]) => op), ["trash"]);
  }
});

test("A file dropped on a folder goes into that folder", async (t) => {
  const album = `${documents}/Album`;
  const harness = createUploadHarness(t, {
    objects: [stored("photo.jpg")],
    listings: { [album]: [stored("sea.jpg", album)] },
    answer: "both",
  });
  await finishAll(harness, harness.actions.uploadFiles([file("photo.jpg"), file("sea.jpg")], album));
  assert.deepEqual(harness.asked, [["sea.jpg"]]);
  assert.deepEqual(harness.calls.map((call) => call.uri), [`${album}/photo.jpg`, `${album}/sea 2.jpg`]);
});

test("Two files of one name that are dropped on a folder are both asked about and both kept", async (t) => {
  const album = `${documents}/Album`;
  // `ended`: the later file is saved before the question about the first one is answered.
  for (const [order, ended] of [["later first", true], ["both at once", true], ["both at once", false]]) {
    const at = `${order}, ${ended}`;
    const there = [stored("scan.pdf", album)], listings = [], questions = [];
    let held = true;
    const harness = createUploadHarness(t, {
      list: async () => {
        if (held) await new Promise((done) => listings.push(done));
        return [...there];
      },
      answer: () => new Promise((done) => questions.push(done)),
    });
    const invoice = file("scan.pdf"), receipt = file("scan.pdf");
    const uploads = [invoice, receipt].map((one) => harness.actions.uploadFiles([one], album));
    await nextTurn();
    held = false;
    const arrive = async (call) => {
      there.push(stored(call.uri.split("/").at(-1), album));
      call.resolve();
      await nextTurn();
    };
    listings[1]();
    await nextTurn();
    if (order === "both at once") listings[0]();
    await nextTurn();
    questions[0]("both");
    await nextTurn();
    assert.deepEqual([harness.calls[0].uri, harness.calls[0].file === receipt], [`${album}/scan 2.pdf`, true], at);
    if (ended) {
      await arrive(harness.calls[0]);
      assert.equal(harness.statuses.at(-1), "Uploaded 1 file.", at);
    }
    listings[0]();
    await nextTurn();
    questions[1]("both");
    await nextTurn();
    assert.deepEqual([harness.calls[1].uri, harness.calls[1].file === invoice], [`${album}/scan 3.pdf`, true], at);
    for (const call of harness.calls.slice(ended ? 1 : 0)) await arrive(call);
    await Promise.all(uploads);
    assert.equal(harness.asked.length, 2, at);
    assert.equal(harness.statuses.at(-1), "Uploaded 1 file.", at);
    assert.ok(harness.state.uploads.every((upload) => upload.confirmed), at);
  }
});

test("A second file of a name that is still on its way is asked about, and never replaces the first", async (t) => {
  const met = [];
  const harness = createUploadHarness(t, { answer: (there) => { met.push(there.map(({ name, capabilities }) => [name, capabilities])); return "both"; } });
  const first = harness.actions.uploadFiles([file("scan.pdf")]);
  const second = harness.actions.uploadFiles([file("scan.pdf")]);
  await nextTurn();
  // Nothing of it is at Home yet that could go to Trash.
  assert.deepEqual(met, [[["scan.pdf", []]]]);
  assert.deepEqual(harness.calls.map(({ uri }) => uri), [`${documents}/scan.pdf`, `${documents}/scan 2.pdf`]);
  for (const call of harness.calls) call.resolve();
  await Promise.all([first, second]);
});

test("A file that Home refused gives its name back at once, while the rest of its batch goes on", async (t) => {
  const album = `${documents}/Album`;
  // The next file of that name comes after the refusal, or its question stands by then.
  for (const folder of [album, ""]) for (const asks of [false, true]) {
    const at = `${folder || "the open folder"}, the question stands: ${asks}`, questions = [];
    const harness = createUploadHarness(t, { answer: () => new Promise((done) => questions.push(done)) });
    const batch = harness.actions.uploadFiles([file("scan.pdf"), file("long.txt")], folder);
    await nextTurn();
    const next = () => harness.actions.uploadFiles([file("scan.pdf"), file("long.txt")], folder);
    let later = asks && next();
    await nextTurn();
    harness.calls[0].reject(Object.assign(new Error("This file is too large for the current upload service."), { refused: true }));
    await nextTurn();
    later ||= next();
    await nextTurn();
    // The one that is still on its way keeps its name.
    assert.deepEqual(harness.asked, [asks ? ["scan.pdf", "long.txt"] : ["long.txt"]], at);
    questions[0]("both");
    await nextTurn();
    harness.calls[2].resolve();
    await nextTurn();
    assert.deepEqual(harness.calls.map(({ uri }) => uri.slice((folder || documents).length + 1)), ["scan.pdf", "long.txt", "scan.pdf", "long 2.txt"], at);
    harness.calls[1].resolve();
    harness.calls[3].resolve();
    await Promise.all([batch, later]);
    assert.deepEqual(harness.state.uploads.map(({ name, confirmed }) => [name, confirmed]),
      [["scan.pdf", false], ["long.txt", true], ["scan.pdf", true], ["long 2.txt", true]], at);
  }
});

test("A file that cannot be uploaded does not stop the others", async (t) => {
  const folder = { name: "Album", size: 96, type: "" };
  const film = { name: "film.mov", size: 100 * 1024 * 1024 + 1, type: "video/quicktime" };
  // An old folder with the name of the one that cannot be sent is not touched.
  const harness = createUploadHarness(t, { objects: [stored("Album"), stored("film.mov")], answer: "replace" });
  const result = harness.actions.uploadFiles(
    [file("one.jpg"), folder, film, file("two.jpg"), file("three.jpg")], "", new Set([folder]),
  );
  await nextTurn();
  harness.calls[0].resolve();
  await nextTurn();
  harness.calls[1].reject(Object.assign(new Error("The disk is full"), { refused: true }));
  await nextTurn();
  harness.calls[2].resolve();
  await result;

  assert.deepEqual(harness.calls.map((call) => call.uri), ["one.jpg", "two.jpg", "three.jpg"].map((name) => `${documents}/${name}`));
  assert.deepEqual(harness.asked, []);
  assert.deepEqual(harness.ops, []);
  assert.deepEqual(harness.state.uploads.map(({ name, status }) => [name, status]), [
    ["one.jpg", "Complete"],
    ["two.jpg", "Upload not confirmed. The disk is full. Check the destination before retrying."],
    ["three.jpg", "Complete"],
    ["Album", "Not uploaded. Folders cannot be uploaded."],
    ["film.mov", "Not uploaded. Larger than 100 MB."],
  ]);
  assert.equal(harness.statuses.at(-1), "Uploaded 2 of 5 files.");
  // The rows that say why stay.
  harness.timers.shift()();
  assert.equal(harness.state.uploads.length, 5);
});

test("A full disk is told on the row, and nothing asks to look for a file that was never sent", async (t) => {
  for (const [objects, answer, more] of [[[], "", ""], [[stored("film.mp4")], "replace", " The old file is still there."]]) {
    const page = pageStatusLine();
    const opened = [];
    const harness = createUploadHarness(t, { objects, answer, openTarget: (...args) => { opened.push(args); return true; } });
    const result = harness.actions.uploadFiles([file("film.mp4"), file("next.txt")]);
    await nextTurn();
    const full = Object.assign(new Error("not enough free space: this needs 0.1 GB plus 2 GB kept free"), { refused: false, code: "not_enough_space" });
    harness.calls[0].reject(full);
    // It waits for the person, who ends it here.
    await nextTurn();
    assert.deepEqual(harness.state.uploads.map(({ status }) => status),
      ["Not saved yet. There is not enough free space on this computer. Make room, then choose Save again.", "Queued"]);
    assert.equal(harness.statuses.at(-1), "film.mp4 waits for free space.");
    const container = {};
    createLibraryUploads({ container, state: harness.state });
    const waiting = harness.state.uploads[0];
    await container.onclick({ target: { closest: () => ({ dataset: { uploadId: waiting.id, uploadAnswer: "room" } }) } });
    assert.deepEqual(opened, [["system", { settings: "storage" }]]);
    assert.equal(typeof waiting.answer, "function");
    assert.equal(harness.calls.length, 1);
    harness.state.uploads[0].answer(false);
    const failed = await result.then(() => null, (error) => error);
    const words = "There is not enough free space on this computer. Make room, then upload again.";
    assert.deepEqual(harness.state.uploads.map(({ status }) => status), [`Not uploaded. ${words}${more}`, "Not started"]);
    page.showError(failed);
    assert.equal(page.text(), words);
    assert.equal(harness.calls.length, 1);
  }
});

test("With room on the disk again, an upload goes on with what Home kept of it, and the rest follows", async (t) => {
  const harness = createUploadHarness(t, { objects: [stored("film.mp4")], answer: "replace" });
  const result = harness.actions.uploadFiles([file("film.mp4"), file("next.txt")]);
  await nextTurn();
  const full = (more) => Object.assign(new Error("full"), { code: "not_enough_space" }, more);
  const saved = [];
  const givenUp = () => assert.fail("what Home kept was thrown away");
  harness.calls[0].reject(full({
    giveUp: givenUp,
    again: async () => {
      saved.push("first try");
      throw full({ giveUp: givenUp, again: async () => { saved.push("second try"); return { object: { uri: harness.calls[0].uri, revision: "new" } }; } });
    },
  }));
  for (const tries of [["first try"], ["first try", "second try"]]) {
    await nextTurn();
    // The old file goes to Trash only when the new one is there.
    assert.deepEqual(harness.ops, []);
    harness.state.uploads[0].answer(true);
    await nextTurn();
    assert.deepEqual(saved, tries);
  }
  assert.equal(harness.calls.length, 2, "the file was not sent again");
  harness.calls[1].resolve();
  await result;
  assert.deepEqual(harness.ops.map(([op]) => op), ["trash", "rename"]);
  assert.deepEqual(harness.state.uploads.map(({ status }) => status), ["Complete", "Complete"]);
});

test("The status line says why when one file did not go", async (t) => {
  const harness = createUploadHarness(t);
  const film = { name: "film.mov", size: 100 * 1024 * 1024 + 1, type: "video/quicktime" };
  await finishAll(harness, harness.actions.uploadFiles([file("one.jpg"), film]));
  assert.equal(harness.statuses.at(-1), "Uploaded 1 of 2 files. Larger than 100 MB.");
  const result = harness.actions.uploadFiles([file("two.jpg")]);
  await nextTurn();
  harness.calls.at(-1).reject(Object.assign(new Error("The disk is full"), { refused: true }));
  await result;
  assert.equal(harness.statuses.at(-1), "Uploaded 0 of 1 file. The disk is full.");
});

test("The status line says what was uploaded or moved, whatever the number or the name", async (t) => {
  const page = pageStatusLine();
  const harness = createUploadHarness(t, { said: page.setStatus });
  const files = Array.from({ length: 412 }, (_, index) => file(`photo ${index}.jpg`));
  const result = harness.actions.uploadFiles(files);
  for (let index = 0; index < files.length; index += 1) {
    await nextTurn();
    harness.calls[index].resolve();
  }
  await result;
  assert.equal(page.text(), "Uploaded 412 files.");
  for (const line of ["Moved to Trash 450 items.", "Moved IMG-456.jpg to Trash.", "Downloaded Objects.pdf."]) {
    page.setStatus(line);
    assert.equal(page.text(), line);
  }
  page.showError(new Error("Library request failed: 502"));
  assert.equal(page.text(), "Library action could not be completed.");
});

test("An old file that cannot go to Trash keeps its place, and the next upload goes", async (t) => {
  const harness = createUploadHarness(t, { objects: [stored("a.pdf"), stored("b.pdf")], answer: "replace", refused: "/a.pdf" });
  await finishAll(harness, harness.actions.uploadFiles([file("a.pdf"), file("b.pdf")]));
  // Both new files are there first, under a name of their own.
  assert.deepEqual(harness.calls.map((call) => call.uri.replace(new RegExp(UUID), "own")), [`${documents}/a own.pdf`, `${documents}/b own.pdf`]);
  assert.deepEqual(harness.ops.map(([op, { uri, name }]) => [op, uri, name]), [
    ["trash", `${documents}/a.pdf`, undefined],
    ["trash", `${documents}/b.pdf`, undefined],
    ["rename", harness.calls[1].uri, "b.pdf"],
  ]);
  assert.deepEqual(harness.state.uploads.map(({ status }) => status), [
    `Replace did not finish. Home cannot open it. The new file is there as "${ownName(harness)}". Look for the old file here and in Trash.`, "Complete",
  ]);
});

test("A Space takes smaller files, and the page says so before it sends one", async (t) => {
  const harness = createUploadHarness(t);
  harness.state.currentUri = "localhost://WebSpaces/Project";
  const files = [{ ...file("large.pdf"), size: 8 * 1024 * 1024 + 1 }, { ...file("note.pdf"), size: 8 * 1024 * 1024 }];
  await finishAll(harness, harness.actions.uploadFiles(files));
  assert.deepEqual(harness.calls.map((call) => call.uri), ["localhost://WebSpaces/Project/note.pdf"]);
  assert.deepEqual(harness.state.uploads.map(({ status }) => status), ["Complete", "Not uploaded. Larger than 8 MB, the limit of a Space."]);
  assert.equal(harness.statuses.at(-1), "Uploaded 1 of 2 files. Larger than 8 MB, the limit of a Space.");
});

test("a name from a Mac arrives with whole letters and meets the same name in any spelling", async (t) => {
  const old = { uri: "localhost://Users/test/Documents/Ma\u0308rz.pdf", name: "Ma\u0308rz.pdf", revision: "1" };
  const replace = createUploadHarness(t, { objects: [old], answer: "replace" });
  const replacing = replace.actions.uploadFiles([file("März.pdf")]);
  await nextTurn();
  assert.deepEqual(replace.asked, [["Ma\u0308rz.pdf"]], "Library asks before it replaces");
  const first = replace.calls[0].uri;
  assert.match(first, new RegExp(`^${documents}/März ${UUID}\\.pdf$`));
  replace.calls[0].resolve(saved(first));
  await replacing;
  assert.deepEqual(replace.ops, [["trash", { uri: old.uri, if_revision: "1" }], ["rename", { uri: first, name: "März.pdf", if_revision: `new:${ownName(replace)}` }]]);

  const both = createUploadHarness(t, { objects: [old], answer: "both" });
  both.actions.uploadFiles([file("Ma\u0308rz.pdf"), file("한글.txt".normalize("NFD"))]);
  await nextTurn();
  assert.equal(both.state.uploads[0].name, "März 2.pdf");
  assert.equal(both.state.uploads[1].name, "한글.txt");

  const other = createUploadHarness(t, { objects: [{ ...old, name: "ﬁ.txt" }], answer: "" });
  other.actions.uploadFiles([file("fi.txt")]);
  await nextTurn();
  assert.deepEqual(other.asked, [], "letters that only look alike are another name");
});
