import assert from "node:assert/strict";
import test from "node:test";

import {
  SHELL_LAYOUT_MESSAGE,
  bindCapsuleLayout,
  capsuleFrameVisible,
  postShellLayout,
  shellLayout,
} from "../capsules/home/browser/gui/shell-capsule-layout.js";

class FakeFrame {
  constructor(left = 0) {
    this.messages = [];
    this.isConnected = true;
    this.parentElement = null;
    this.dataset = {};
    this.style = {};
    this.hidden = false;
    this.getBoundingClientRect = () => ({ width: 200, height: 200, top: 0, left, bottom: 200, right: left + 200 });
    this.contains = (node) => node === this;
    this.contentWindow = {
      postMessage: (message, targetOrigin) => this.messages.push({ message, targetOrigin }),
    };
  }
}

function fakeView({ width = 390, height = 844, coarse = true } = {}) {
  const listeners = new Map();
  return {
    innerWidth: width,
    innerHeight: height,
    HTMLIFrameElement: FakeFrame,
    setTimeout: (look) => listeners.set("look", look),
    clearTimeout: () => listeners.delete("look"),
    getComputedStyle: (node) => ({ display: "block", visibility: "visible", opacity: "1", ...node.style }),
    MutationObserver: class {
      constructor(callback) { this.callback = callback; }
      observe() { listeners.set("mutation", this.callback); }
      disconnect() { listeners.delete("mutation"); }
    },
    matchMedia: (query) => ({ matches: coarse && (query === "(pointer: coarse)" || query === "(hover: none)") }),
    addEventListener: (type, listener) => listeners.set(type, listener),
    removeEventListener: (type) => listeners.delete(type),
    resize(nextWidth, nextHeight) {
      this.innerWidth = nextWidth;
      this.innerHeight = nextHeight;
      listeners.get("resize")?.();
    },
    listeners,
  };
}

function fakeDocument(frames) {
  const listeners = new Map();
  return {
    hidden: false,
    documentElement: {},
    // The later one lies over the earlier ones.
    elementFromPoint: (x, y) => frames.findLast((frame) => {
      const { left, right, top, bottom } = frame.getBoundingClientRect();
      return x >= left && x < right && y >= top && y < bottom;
    }) ?? null,
    querySelectorAll: (selector) => (selector === "iframe" ? frames : []),
    addEventListener: (type, listener, capture) => listeners.set(`${type}:${capture === true}`, listener),
    removeEventListener: (type, _listener, capture) => listeners.delete(`${type}:${capture === true}`),
    load(target) {
      listeners.get("load:true")?.({ target });
    },
    listeners,
  };
}

test("shellLayout reports the size class and pointer class", () => {
  assert.deepEqual(shellLayout(fakeView()), { formFactor: "phone", pointer: "coarse" });
  assert.deepEqual(shellLayout(fakeView({ width: 1440, height: 900, coarse: false })), { formFactor: "desktop", pointer: "fine" });
});

test("postShellLayout sends the typed message and survives a torn-down frame", () => {
  const frame = new FakeFrame();
  postShellLayout(frame.contentWindow, { formFactor: "phone", pointer: "coarse" });
  assert.deepEqual(frame.messages, [
    { message: { type: SHELL_LAYOUT_MESSAGE, layout: { formFactor: "phone", pointer: "coarse" } }, targetOrigin: "*" },
  ]);
  assert.doesNotThrow(() => postShellLayout({ postMessage: () => { throw new Error("detached"); } }, {}));
  assert.doesNotThrow(() => postShellLayout(null, {}));
});

test("bindCapsuleLayout posts to existing frames, to each frame as it loads, and only on a size-class change", () => {
  const existing = new FakeFrame();
  const frames = [existing];
  const view = fakeView();
  const doc = fakeDocument(frames);
  const unbind = bindCapsuleLayout(doc, view);
  assert.equal(existing.messages.length, 1, "a frame that loaded before binding gets the layout");
  assert.ok(doc.listeners.has("load:true"), "load does not bubble, so the listener must capture");

  const late = new FakeFrame(200);
  frames.push(late);
  doc.load(late);
  assert.deepEqual(late.messages.map((entry) => entry.message.layout), [{ formFactor: "phone", pointer: "coarse", visible: true, front: true }]);

  doc.load({ tagName: "IMG" });
  view.resize(400, 850);
  assert.equal(existing.messages.length, 1, "a resize inside the same size class posts nothing");

  view.resize(820, 1180);
  assert.deepEqual(existing.messages.at(-1).message.layout, { formFactor: "tablet", pointer: "coarse", visible: true, front: true });
  assert.equal(late.messages.length, 2, "a size-class change reaches every frame");

  const beforeRequest = existing.messages.length;
  view.listeners.get("message")({ data:{ type:SHELL_LAYOUT_MESSAGE, request:true }, source:{} });
  assert.equal(existing.messages.length, beforeRequest, "foreign frame cannot request a snapshot");
  view.listeners.get("message")({ data:{ type:SHELL_LAYOUT_MESSAGE, request:true }, source:existing.contentWindow });
  assert.equal(existing.messages.length, beforeRequest + 1, "late capsule initialization gets a snapshot");
  unbind();
  assert.equal(doc.listeners.size, 0);
  assert.equal(view.listeners.size, 0);
});


test("A frame counts as seen while other windows lie over less than half of it", () => {
  const under = new FakeFrame();
  const frames = [under];
  const view = fakeView();
  const doc = fakeDocument(frames);
  const unbind = bindCapsuleLayout(doc, view);
  const elsewhere = { contains: () => false };
  const look = () => { view.listeners.get("mutation")([{ target: elsewhere }]); view.listeners.get("look")(); };
  const visible = () => under.messages.at(-1).message.layout.visible;
  for (const [left, seen] of [[0, false], [90, false], [110, true], [0, false], [200, true]]) {
    frames.splice(1, 1, new FakeFrame(left));
    look();
    assert.equal(visible(), seen, `another window at ${left}`);
  }
  // Something of its own lies over the page: it is still this window that is seen.
  const body = { dataset: {}, style: {}, parentElement: null, contains: (node) => node === frames[1] || node === under };
  under.parentElement = body;
  frames.splice(1, 1, new FakeFrame(0));
  look();
  assert.equal(visible(), true);
  unbind();
  assert.equal(view.listeners.size, 0);
});

test("Home presentation changes own frame visibility and teardown stops observations", () => {
  const frame = new FakeFrame();
  const parent = { dataset: {}, style: {}, parentElement: null, contains: node => node === frame };
  frame.parentElement = parent;
  const view = fakeView();
  const doc = fakeDocument([frame]);
  const unbind = bindCapsuleLayout(doc, view);
  const visible = () => frame.messages.at(-1).message.layout.visible;
  const mutate = () => view.listeners.get("mutation")([{ target: parent }]);
  assert.equal(visible(), true);
  for (const style of [{ visibility: "hidden" }, { display: "none" }, { opacity: "0" }]) {
    parent.style = style; mutate(); assert.equal(visible(), false);
    parent.style = {}; mutate(); assert.equal(visible(), true);
  }
  parent.dataset.spaceVisible = "false"; mutate(); assert.equal(visible(), false);
  parent.dataset.spaceVisible = "true"; mutate(); assert.equal(visible(), true);
  parent.hidden = true; mutate(); assert.equal(visible(), false);
  parent.hidden = false; mutate(); assert.equal(visible(), true);
  doc.hidden = true; doc.listeners.get("visibilitychange:false")(); assert.equal(visible(), false);
  doc.hidden = false; doc.listeners.get("visibilitychange:false")(); assert.equal(visible(), true);
  const count = frame.messages.length;
  view.listeners.get("mutation")([{ target: { contains: () => false } }]);
  assert.equal(frame.messages.length, count, "unrelated DOM changes post nothing");
  frame.isConnected = false;
  assert.equal(capsuleFrameVisible(frame, doc, view), false);
  unbind();
  assert.equal(view.listeners.size, 0);
  assert.equal(doc.listeners.size, 0);
});
