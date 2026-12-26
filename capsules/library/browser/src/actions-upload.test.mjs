import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

import { createLibraryActions } from "./actions.js";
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

function createUploadHarness(t, { objects = [], listings = {}, answer = "", refused = "", said = () => {} } = {}) {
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
    uploads: [],
  };
  const calls = [];
  const statuses = [];
  let readOnly = false;
  let refreshCount = 0;
  let refreshError = null;
  let refusedOp = "";
  const actions = createLibraryActions({
    state,
    askSameName: async (there) => {
      asked.push(there.map((object) => object.name));
      return answer;
    },
    currentFolderReadOnly: () => readOnly,
    async providerApi(op, payload) {
      if (op === "list") return { objects: listings[payload.uri] || [] };
      if (op === refusedOp) throw new Error(`${op} refused`);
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
        calls.push({ ...request, resolve, reject });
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
    refuse(op) {
      refusedOp = op;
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

async function finishAll(harness, result) {
  for (let index = 0; index < 10; index += 1) {
    await nextTurn();
    for (const call of harness.calls) call.resolve({});
  }
  await result;
}

test("An upload asks before it meets a file with the same name", async (t) => {
  const replacing = [
    ["trash", { uri: `${documents}/Scan.pdf`, if_revision: "rev:Scan.pdf" }],
    ["rename", { uri: `${documents}/scan 3.pdf`, name: "scan.pdf" }],
  ];
  for (const [answer, wanted, sent, ops] of [
    ["replace", ["scan.pdf", "new.pdf", "scan 2.pdf"], ["scan 3.pdf", "new.pdf", "scan 2.pdf"], replacing],
    ["both", ["scan 2.pdf", "new.pdf", "scan 3.pdf"], ["scan 2.pdf", "new.pdf", "scan 3.pdf"], []],
    ["", [], [], []],
  ]) {
    const harness = createUploadHarness(t, { objects: [stored("Scan.pdf"), stored("other.pdf")], answer });
    // Two files with one name can come from one search result.
    const files = [file("scan.pdf"), file("new.pdf"), file("scan.pdf")];
    await finishAll(harness, harness.actions.uploadFiles(files));

    assert.deepEqual(harness.asked, [["Scan.pdf"]], answer);
    assert.deepEqual(harness.calls.map((call) => call.uri), sent.map((name) => `${documents}/${name}`), answer);
    assert.deepEqual(harness.state.uploads.map((upload) => upload.name), wanted, answer);
    assert.deepEqual(harness.ops, ops, answer);
    if (!answer) assert.deepEqual(harness.statuses, ["Nothing was uploaded."]);
  }
});

test("Replace leaves the old file in its folder until the new one is there", async (t) => {
  const harness = createUploadHarness(t, { objects: [stored("scan.pdf")], answer: "replace" });
  const result = harness.actions.uploadFiles([file("scan.pdf")]);
  await nextTurn();
  harness.calls[0].onProgress(1);
  // A page that ends here has asked Home for nothing but a file under a free name.
  assert.equal(harness.calls[0].uri, `${documents}/scan 2.pdf`);
  assert.deepEqual(harness.ops, []);

  const rejected = assert.rejects(result, /The disk is full/);
  harness.calls[0].reject(new Error("The disk is full"));
  await rejected;
  assert.deepEqual(harness.ops, []);
  assert.equal(harness.state.uploads[0].status, "Upload not confirmed. The old file is still there.");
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
    harness.calls[0].resolve({});
    await rejected;
    assert.deepEqual(harness.ops.map(([op]) => op), done, refused);
    assert.equal(harness.state.uploads[0].confirmed, false, refused);
    assert.equal(
      harness.state.uploads[0].status,
      `Replace did not finish. The new file is there as "scan 2.pdf". ${where}`,
    );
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
    harness.calls[index].resolve({});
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
  const harness = createUploadHarness(t, { objects: [stored("a.pdf"), stored("b.pdf")], answer: "replace", refused: "a.pdf" });
  await finishAll(harness, harness.actions.uploadFiles([file("a.pdf"), file("b.pdf")]));
  // Both new files are there first, under a free name.
  assert.deepEqual(harness.calls.map((call) => call.uri), [`${documents}/a 2.pdf`, `${documents}/b 2.pdf`]);
  assert.deepEqual(harness.ops.map(([op, { uri, name }]) => [op, uri, name]), [
    ["trash", `${documents}/a.pdf`, undefined],
    ["trash", `${documents}/b.pdf`, undefined],
    ["rename", `${documents}/b 2.pdf`, "b.pdf"],
  ]);
  assert.deepEqual(harness.state.uploads.map(({ status }) => status), [
    'Replace did not finish. Home cannot open it. The new file is there as "a 2.pdf". Look for the old file here and in Trash.', "Complete",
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
  const first = "localhost://Users/test/Documents/März 2.pdf";
  assert.equal(replace.calls[0].uri, first);
  replace.calls[0].resolve();
  await replacing;
  assert.deepEqual(replace.ops, [["trash", { uri: old.uri, if_revision: "1" }], ["rename", { uri: first, name: "März.pdf" }]]);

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
