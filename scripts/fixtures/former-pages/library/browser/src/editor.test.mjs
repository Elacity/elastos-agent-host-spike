import assert from "node:assert/strict";
import test from "node:test";

import { createLibraryEditor } from "./editor.js";

class FakeLabel {
  constructor(onReplace) {
    this.onReplace = onReplace;
  }

  replaceWith(node) {
    this.onReplace(node);
  }
}

class FakeInput {
  constructor() {
    this.className = "";
    this.value = "";
    this.listeners = new Map();
  }

  focus() {}

  select() {}

  setSelectionRange(start, end) {
    this.marked = this.value.slice(start, end);
  }

  addEventListener(type, listener) {
    const listeners = this.listeners.get(type) || [];
    listeners.push(listener);
    this.listeners.set(type, listeners);
  }

  dispatch(type, event = {}) {
    for (const listener of this.listeners.get(type) || []) {
      listener({
        preventDefault() {},
        ...event,
      });
    }
  }
}

function flush() {
  return new Promise((resolve) => setTimeout(resolve, 0));
}

test("Library editor lets a new-folder name retry after a failed validation", async () => {
  const statuses = [];
  const requests = [];
  let input = null;
  let reloads = 0;
  const state = {
    currentUri: "localhost://Users/test/Documents",
    draftCounter: 0,
    objects: [],
    selectedUris: new Set(),
  };

  const previousWindow = globalThis.window;
  const previousDocument = globalThis.document;
  const previousCss = globalThis.CSS;
  globalThis.window = {
    requestAnimationFrame(callback) {
      callback();
    },
  };
  globalThis.document = {
    createElement(tag) {
      assert.equal(tag, "input");
      input = new FakeInput();
      return input;
    },
  };
  globalThis.CSS = { escape(value) { return value; } };

  try {
    const editor = createLibraryEditor({
      content: {
        querySelector(selector) {
          assert.match(selector, /^\[data-name-uri="draft:/);
          return new FakeLabel(() => {});
        },
      },
      async loadCurrentFolder() {
        reloads += 1;
      },
      async providerApi(op, payload) {
        requests.push({ op, payload });
        if (op === "mkdir" && payload.name === "/") {
          throw new Error("Library action could not be completed.");
        }
        return { object: { uri: `${payload.parent_uri}/${payload.name}` } };
      },
      renderContent() {},
      setObjects(objects) {
        state.objects = objects;
      },
      setStatus(status) {
        statuses.push(status);
      },
      showError(error) {
        statuses.push(error.message);
      },
      state,
    });

    editor.startCreateObject("directory");
    assert.equal(statuses.at(-1), "Name the new folder.");
    assert.ok(input, "rename editor should open");

    input.value = "/";
    input.dispatch("keydown", { key: "Enter" });
    await flush();
    assert.equal(statuses.at(-1), "Library action could not be completed.");

    input.value = "audit-retry";
    input.dispatch("input");
    assert.equal(statuses.at(-1), "Name the new folder.");

    input.dispatch("keydown", { key: "Enter" });
    await flush();
    assert.deepEqual(
      requests.map(({ op, payload }) => ({ op, name: payload.name })),
      [
        { op: "mkdir", name: "/" },
        { op: "mkdir", name: "audit-retry" },
      ],
    );
    assert.equal(statuses.at(-1), "Created audit-retry.");
    assert.equal(reloads, 1);
  } finally {
    globalThis.window = previousWindow;
    globalThis.document = previousDocument;
    globalThis.CSS = previousCss;
  }
});

test("a new text document says that Home cannot write in it yet, after the folder was read again", async (t) => {
  const done = [];
  let input = null;
  const before = [globalThis.window, globalThis.document, globalThis.CSS];
  t.after(() => { [globalThis.window, globalThis.document, globalThis.CSS] = before; });
  globalThis.window = { requestAnimationFrame: (callback) => callback() };
  globalThis.document = { createElement: () => (input = new FakeInput()) };
  globalThis.CSS = { escape: (value) => value };
  const editor = createLibraryEditor({
    content: { querySelector: () => new FakeLabel(() => {}) },
    loadCurrentFolder: async () => { done.push("folder read"); },
    providerApi: async (op, payload) => { done.push(`${op} ${payload.uri} create_only=${payload.create_only}`); },
    renderContent() {},
    setObjects() {},
    setStatus: (status) => { done.push(status); },
    showError: (error) => { done.push(error.message); },
    state: { currentUri: "localhost://Users/test/Documents", draftCounter: 0, objects: [], selectedUris: new Set() },
  });
  editor.startCreateObject("file");
  assert.equal(input.marked, "New File", "the ending of the name stays");
  input.value = "Notes.txt";
  input.dispatch("keydown", { key: "Enter" });
  await flush();
  assert.deepEqual(done, [
    "Name the new text document.",
    "write localhost://Users/test/Documents/Notes.txt create_only=true",
    "folder read",
    "Created Notes.txt. Home cannot write in it yet: download it, edit it on your computer and upload it again.",
  ]);
});

test("a key that only chooses a word of an input method does not end a rename", async () => {
  const renames = [];
  let input = null;
  let drawn = 0;
  const previousDocument = globalThis.document;
  const previousCss = globalThis.CSS;
  globalThis.document = { createElement: () => (input = new FakeInput()) };
  globalThis.CSS = { escape: (value) => value };
  try {
    const editor = createLibraryEditor({
      content: { querySelector: () => new FakeLabel(() => {}) },
      async loadCurrentFolder() {},
      async providerApi(op, payload) {
        renames.push([op, payload.name]);
        return {};
      },
      renderContent() { drawn += 1; },
      setObjects() {},
      setStatus() {},
      showError(error) { throw error; },
      state: { currentUri: "localhost://Users/test/Documents", objects: [], selectedUris: new Set() },
    });
    editor.startRename({ uri: "localhost://Users/test/Documents/a", name: "a", kind: "directory", revision: "1" });
    input.value = "旅行";
    input.dispatch("keydown", { key: "Enter", isComposing: true });
    input.dispatch("keydown", { key: "Enter", keyCode: 229 });
    input.dispatch("keydown", { key: "Escape", isComposing: true });
    await flush();
    assert.deepEqual(renames, []);
    assert.equal(drawn, 0, "the field stays open");
    input.value = "旅行の計画";
    input.dispatch("keydown", { key: "Enter", keyCode: 13 });
    await flush();
    assert.deepEqual(renames, [["rename", "旅行の計画"]]);
  } finally {
    globalThis.document = previousDocument;
    globalThis.CSS = previousCss;
  }
});
