import assert from "node:assert/strict";
import test from "node:test";

import { createLibraryActions } from "./actions.js";

function createUploadHarness(t, { objects = [], listings = {}, answer = "" } = {}) {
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
  const actions = createLibraryActions({
    state,
    askSameName: async (there) => {
      asked.push(there.map((object) => object.name));
      return answer;
    },
    currentFolderReadOnly: () => readOnly,
    async providerApi(op, payload) {
      if (op === "list") return { objects: listings[payload.uri] || [] };
      ops.push([op, payload]);
      return {};
    },
    renderUploads() {},
    setStatus(status) {
      statuses.push(status);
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
  for (const [answer, wanted, trashed] of [
    ["replace", ["scan.pdf", "new.pdf", "scan 2.pdf"], ["Scan.pdf"]],
    ["both", ["scan 2.pdf", "new.pdf", "scan 3.pdf"], []],
    ["", [], []],
  ]) {
    const harness = createUploadHarness(t, { objects: [stored("Scan.pdf"), stored("other.pdf")], answer });
    // Two files with one name can come from one search result.
    const files = [file("scan.pdf"), file("new.pdf"), file("scan.pdf")];
    await finishAll(harness, harness.actions.uploadFiles(files));

    assert.deepEqual(harness.asked, [["Scan.pdf"]], answer);
    assert.deepEqual(harness.calls.map((call) => call.uri), wanted.map((name) => `${documents}/${name}`), answer);
    assert.deepEqual(harness.state.uploads.map((upload) => upload.name), wanted, answer);
    assert.deepEqual(
      harness.ops,
      trashed.map((name) => ["trash", { uri: `${documents}/${name}`, if_revision: `rev:${name}` }]),
      answer,
    );
    if (!answer) assert.deepEqual(harness.statuses, ["Nothing was uploaded."]);
  }
});

test("An upload that fails after a replace says where the old file is", async (t) => {
  const harness = createUploadHarness(t, { objects: [stored("scan.pdf")], answer: "replace" });
  const result = harness.actions.uploadFiles([file("scan.pdf")]);
  await nextTurn();
  const rejected = assert.rejects(result, /The disk is full/);
  harness.calls[0].reject(new Error("The disk is full"));
  await rejected;
  assert.equal(harness.state.uploads[0].status, "Upload not confirmed. The old file is in Trash.");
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
