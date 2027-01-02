import assert from "node:assert/strict";
import test from "node:test";

import {
  bindBrowserInputSurface,
  focusKeyboardField,
  plainTextFromClipboardEvent,
} from "./browser-input-surface.js";
import { selkiesMessagesForInput } from "./browser-input.js";
import { bindBrowserInputSurface as bindDesk } from "../../home/browser/gui/screen/browser-input-surface.js";

function clipboardEvent(types, values = {}) {
  return {
    clipboardData: {
      types,
      getData(type) {
        return values[type] ?? "";
      },
    },
  };
}

test("explicit ClipboardEvent accepts only text/plain", () => {
  assert.equal(
    plainTextFromClipboardEvent(
      clipboardEvent(["text/plain"], { "text/plain": "paste me" }),
    ),
    "paste me",
  );
  assert.equal(
    plainTextFromClipboardEvent(
      clipboardEvent(["text/html"], { "text/html": "<b>no</b>" }),
    ),
    "",
  );
  assert.equal(
    plainTextFromClipboardEvent(
      clipboardEvent(["text"], { text: "alias is not accepted" }),
    ),
    "",
  );
});

test("missing or malformed ClipboardEvent data is rejected", () => {
  assert.equal(plainTextFromClipboardEvent(null), "");
  assert.equal(plainTextFromClipboardEvent({ clipboardData: {} }), "");
  assert.equal(
    plainTextFromClipboardEvent({
      clipboardData: {
        types: ["text/plain"],
        getData() {
          return null;
        },
      },
    }),
    "",
  );
});

function fakeTarget(extra = {}) {
  const listeners = new Map();
  return {
    ...extra,
    addEventListener(type, listener) {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(listener);
    },
    fire(type, init = {}) {
      const event = {
        type,
        defaultPrevented: false,
        preventDefault() { this.defaultPrevented = true; },
        stopPropagation() {},
        getModifierState: () => false,
        target: this,
        ...init,
      };
      for (const listener of listeners.get(type) || []) listener(event);
      return event;
    },
  };
}

function surface({ datachannel = true, keyboardCapture = null, optionWritesText = false, bind = bindBrowserInputSurface } = {}) {
  globalThis.document = fakeTarget({ visibilityState: "visible" });
  globalThis.window = fakeTarget({ setTimeout, clearTimeout });
  const inputs = [];
  const staleChecks = [];
  const frames = [];
  const captured = new Set();
  // Mirrors browser.js: input is attributed to the page current when it is
  // sent, and a release for another page's drag is dropped.
  const pages = { current: { page_id: "page:old" } };
  const sent = [];
  const fence = { blocked: false };
  const remoteVideo = fakeTarget({
    hidden: false,
    videoWidth: 1280,
    videoHeight: 720,
    contains: () => false,
    getBoundingClientRect: () => ({ left: 0, top: 0, width: 1280, height: 720 }),
  });
  const renderPanel = fakeTarget({
    focus() {},
    contains: (node) => node === remoteVideo,
    setPointerCapture: (id) => captured.add(id),
    hasPointerCapture: (id) => captured.has(id),
    releasePointerCapture: (id) => captured.delete(id),
  });
  bind({
    copyRemoteClipboardToHost: async () => inputs.push({ type: "copy" }),
    friendlyOpenError: (error) => String(error),
    getCurrentPage: () => pages.current,
    getInputOwner: () => pages.current,
    sameInputOwner: (left, right) => left === right,
    getCurrentView: () => ({ width: 1280, height: 720 }),
    keyboardCapture,
    optionWritesText,
    inputBlocked: () => fence.blocked,
    pasteHostClipboardIntoRemote: async () => {},
    readHostClipboardText: async () => "",
    remoteVideo,
    renderPanel,
    releaseDragButton: (event, owner) => {
      if (owner !== pages.current) return;
      inputs.push(event);
      sent.push({ page: pages.current.page_id, ...event });
    },
    sendBrowserInput: async (event, options = {}) => {
      if (options.isStale) staleChecks.push(options.isStale);
      inputs.push(event);
      sent.push({ page: pages.current.page_id, ...event });
    },
    showStatus: () => {},
    streamsPointerDrag: () => datachannel,
    unlockRemoteAudioFromGesture: () => {},
    requestAnimationFrameFn: (callback) => frames.push(callback),
    cancelAnimationFrameFn: () => {},
  });
  const flushFrames = () => frames.splice(0).forEach((callback) => callback());
  const mouse = (type, clientX, clientY, extra = {}) =>
    renderPanel.fire(type, { pointerType: "mouse", pointerId: 1, button: 0, clientX, clientY, ...extra });
  return { inputs, sent, pages, staleChecks, renderPanel, remoteVideo, mouse, flushFrames, captured, fence };
}

test("mouse event encodes as one Selkies held-button or release message", () => {
  assert.deepEqual(selkiesMessagesForInput({ type: "mouse", x: 10.4, y: 20.6, buttons: 1 }), ["m,10,21,1,0"]);
  assert.deepEqual(selkiesMessagesForInput({ type: "mouse", x: 30, y: 40, buttons: 0 }), ["m,30,40,0,0"]);
});

test("a drag stays with its page: a replaced page ends it without sending to the replacement", () => {
  // #482 fixture: down x=100 on old page, move x=120 queued, page replaced
  // before the frame, frame flushed, up x=140.
  const h = surface();
  h.mouse("pointerdown", 100, 100);
  h.mouse("pointermove", 120, 100);
  h.pages.current = { page_id: "page:replacement" };
  h.flushFrames();
  h.mouse("pointerup", 140, 100);
  assert.deepEqual(h.sent, [{ page: "page:old", type: "mouse", x: 100, y: 100, buttons: 1 }]);
  assert.equal(h.captured.size, 0, "the retired drag drops pointer capture");
});

test("a move after page replacement ends the drag, and a fresh gesture on the new page works", () => {
  const h = surface();
  h.mouse("pointerdown", 100, 100);
  h.mouse("pointermove", 120, 100);
  h.flushFrames();
  h.pages.current = { page_id: "page:replacement" };
  h.mouse("pointermove", 160, 100);
  h.flushFrames();
  h.mouse("pointerup", 170, 100);
  h.mouse("pointerdown", 200, 200);
  h.mouse("pointermove", 220, 200);
  h.flushFrames();
  h.mouse("pointerup", 230, 200);
  assert.deepEqual(h.sent, [
    { page: "page:old", type: "mouse", x: 100, y: 100, buttons: 1 },
    { page: "page:old", type: "mouse", x: 120, y: 100, buttons: 1 },
    { page: "page:replacement", type: "mouse", x: 200, y: 200, buttons: 1 },
    { page: "page:replacement", type: "mouse", x: 220, y: 200, buttons: 1 },
    { page: "page:replacement", type: "mouse", x: 230, y: 200, buttons: 0 },
  ]);
});

test("blur after page replacement retires the drag without a replacement-page release", () => {
  const h = surface();
  h.mouse("pointerdown", 100, 100);
  h.mouse("pointermove", 120, 100);
  h.pages.current = { page_id: "page:replacement" };
  globalThis.window.fire("blur");
  h.flushFrames();
  assert.deepEqual(h.sent, [{ page: "page:old", type: "mouse", x: 100, y: 100, buttons: 1 }]);
});

test("datachannel mouse drag sends press, frame-throttled moves, release, and no click", () => {
  const { inputs, renderPanel, mouse, flushFrames, captured } = surface();
  mouse("pointerdown", 100, 100);
  mouse("pointermove", 102, 101);
  assert.deepEqual(inputs, [], "movement under 4 px is not a drag");
  mouse("pointermove", 110, 100);
  mouse("pointermove", 150, 100);
  assert.ok(captured.has(1), "drag captures the pointer");
  flushFrames();
  mouse("pointermove", 200, 120);
  mouse("pointerup", 210, 120);
  flushFrames();
  renderPanel.fire("click", { clientX: 210, clientY: 120 });
  assert.deepEqual(inputs, [
    { type: "mouse", x: 100, y: 100, buttons: 1 },
    { type: "mouse", x: 150, y: 100, buttons: 1 },
    { type: "mouse", x: 210, y: 120, buttons: 0 },
  ]);
  assert.equal(captured.size, 0, "release drops pointer capture");
});

test("a press without movement keeps the Runtime click", () => {
  const { inputs, renderPanel, mouse } = surface();
  mouse("pointerdown", 100, 100);
  mouse("pointermove", 103, 100);
  mouse("pointerup", 103, 100);
  renderPanel.fire("click", { clientX: 103, clientY: 100 });
  assert.deepEqual(inputs, [{ type: "click", x: 103, y: 100 }]);
});

test("a drag cannot start while the frame fence holds pointer input; its click is suppressed", () => {
  const h = surface();
  h.mouse("pointerdown", 100, 100);
  h.fence.blocked = true;
  h.mouse("pointermove", 120, 100);
  h.fence.blocked = false;
  h.mouse("pointermove", 140, 100);
  h.flushFrames();
  h.mouse("pointerup", 150, 100);
  h.renderPanel.fire("click", { clientX: 150, clientY: 100 });
  assert.deepEqual(h.inputs, [], "a press mapped before the fence must not reach the guest");
  assert.equal(h.captured.size, 0);
});

test("drag moves held by the frame fence are dropped; the release is still sent", () => {
  const h = surface();
  h.mouse("pointerdown", 100, 100);
  h.mouse("pointermove", 120, 100);
  h.fence.blocked = true;
  h.flushFrames();
  h.mouse("pointermove", 140, 100);
  h.flushFrames();
  h.mouse("pointerup", 150, 100);
  h.fence.blocked = false;
  h.mouse("pointerdown", 200, 200);
  h.mouse("pointermove", 220, 200);
  h.flushFrames();
  h.mouse("pointerup", 230, 200);
  assert.deepEqual(h.inputs, [
    { type: "mouse", x: 100, y: 100, buttons: 1 },
    { type: "mouse", x: 100, y: 100, buttons: 0 },
    { type: "mouse", x: 200, y: 200, buttons: 1 },
    { type: "mouse", x: 220, y: 200, buttons: 1 },
    { type: "mouse", x: 230, y: 200, buttons: 0 },
  ]);
});

test("pointercancel during a drag sends the release", () => {
  const { inputs, mouse, flushFrames } = surface();
  mouse("pointerdown", 100, 100);
  mouse("pointermove", 120, 100);
  mouse("pointercancel", 0, 0);
  flushFrames();
  assert.deepEqual(inputs, [
    { type: "mouse", x: 100, y: 100, buttons: 1 },
    { type: "mouse", x: 120, y: 100, buttons: 0 },
  ]);
});

for (const [name, end] of [
  ["lostpointercapture", (h) => h.mouse("lostpointercapture", 0, 0)],
  ["window blur", () => globalThis.window.fire("blur")],
  ["pagehide", () => globalThis.window.fire("pagehide")],
  ["hidden tab", () => {
    globalThis.document.visibilityState = "hidden";
    globalThis.document.fire("visibilitychange");
  }],
]) test(`${name} during a drag sends the release`, () => {
  const h = surface();
  h.mouse("pointerdown", 100, 100);
  h.mouse("pointermove", 120, 100);
  end(h);
  h.flushFrames();
  assert.deepEqual(h.inputs, [
    { type: "mouse", x: 100, y: 100, buttons: 1 },
    { type: "mouse", x: 120, y: 100, buttons: 0 },
  ]);
});

for (const [name, bind] of [["Browser", bindBrowserInputSurface], ["Desktop", bindDesk]]) {
  test(`${name} releases a drag once when focus leaves the panel`, () => {
    const h = surface({ bind });
    h.mouse("pointerdown", 100, 100);
    h.mouse("pointermove", 120, 100);
    h.renderPanel.fire("focusout", { relatedTarget: h.remoteVideo });
    assert.ok(h.captured.has(1));
    h.renderPanel.fire("focusout", { relatedTarget: fakeTarget() });
    assert.equal(h.captured.size, 0);
    globalThis.window.fire("blur");
    h.flushFrames();
    assert.deepEqual(h.inputs.map(event => event.buttons), [1, 0]);
  });

  test(`${name} suppresses the trailing drag click across a clock change`, (t) => {
    const h = surface({ bind });
    let now = 1000;
    t.mock.method(Date, "now", () => now);
    h.mouse("pointerdown", 100, 100);
    h.mouse("pointermove", 120, 100);
    h.mouse("pointerup", 120, 100);
    now += 3600000;
    h.mouse("click", 120, 100);
    assert.deepEqual(h.inputs.map(event => event.buttons), [1, 0]);
    h.mouse("pointerdown", 125, 100);
    h.mouse("pointerup", 125, 100);
    h.mouse("click", 125, 100);
    assert.equal(h.inputs.at(-1).type, "click");
  });
}

test("a visible-tab visibilitychange does not end the drag", () => {
  const h = surface();
  h.mouse("pointerdown", 100, 100);
  h.mouse("pointermove", 120, 100);
  globalThis.document.fire("visibilitychange");
  h.flushFrames();
  assert.deepEqual(h.inputs.map((input) => input.buttons), [1, 1]);
});

test("a drag leaving the video clamps to its edge", () => {
  const h = surface();
  h.mouse("pointerdown", 100, 100);
  h.mouse("pointermove", 1400, -50);
  h.flushFrames();
  h.mouse("pointerup", 1500, 800);
  assert.deepEqual(h.inputs, [
    { type: "mouse", x: 100, y: 100, buttons: 1 },
    { type: "mouse", x: 1279, y: 0, buttons: 1 },
    { type: "mouse", x: 1279, y: 719, buttons: 0 },
  ]);
});

test("queued moves of an ended drag are stale", () => {
  const h = surface();
  h.mouse("pointerdown", 100, 100);
  h.mouse("pointermove", 120, 100);
  assert.ok(h.staleChecks.length > 0 && h.staleChecks.every((isStale) => !isStale()));
  h.mouse("pointerup", 130, 100);
  assert.ok(h.staleChecks.every((isStale) => isStale()));
});

test("Runtime-route input falls back to today's click without drag messages", () => {
  const { inputs, renderPanel, mouse, flushFrames } = surface({ datachannel: false });
  mouse("pointerdown", 100, 100);
  mouse("pointermove", 200, 100);
  mouse("pointerup", 200, 100);
  flushFrames();
  renderPanel.fire("click", { clientX: 200, clientY: 100 });
  assert.deepEqual(inputs, [{ type: "click", x: 200, y: 100 }]);
});

test("touch pan and non-primary buttons do not start a mouse drag", () => {
  const { inputs, mouse, flushFrames } = surface();
  mouse("pointerdown", 100, 100, { button: 2 });
  mouse("pointermove", 200, 100);
  flushFrames();
  assert.deepEqual(inputs, []);
});

test("Cmd+A and Ctrl+A send the guest Ctrl+A select-all", () => {
  const { inputs, renderPanel } = surface();
  const meta = renderPanel.fire("keydown", { key: "a", metaKey: true });
  renderPanel.fire("keydown", { key: "A", ctrlKey: true, shiftKey: true });
  renderPanel.fire("keydown", { key: "a", metaKey: true, altKey: true });
  assert.ok(meta.defaultPrevented);
  assert.deepEqual(inputs, [
    { type: "key_combo", keysyms: [65507, 97] },
    { type: "key_combo", keysyms: [65507, 97] },
  ]);
});

const writes = (text) => ({ type: "paste_text", text });
const withAltGraph = { getModifierState: (name) => name === "AltGraph" };

test("a character written with Option or AltGr reaches the page", () => {
  const mac = surface({ optionWritesText: true });
  for (const key of ["@", "ą", "€"]) {
    assert.ok(mac.renderPanel.fire("keydown", { key, altKey: true }).defaultPrevented);
  }
  assert.deepEqual(mac.inputs, [writes("@"), writes("ą"), writes("€")]);

  const windows = surface();
  windows.renderPanel.fire("keydown", { key: "@", ctrlKey: true, altKey: true });
  windows.renderPanel.fire("keydown", { key: "@", ctrlKey: true, altKey: true, ...withAltGraph });
  windows.renderPanel.fire("keydown", { key: "{", ...withAltGraph });
  assert.deepEqual(windows.inputs, [writes("@"), writes("@"), writes("{")]);
});

test("a shortcut with Alt, Control or Command writes nothing", () => {
  const mac = surface({ optionWritesText: true });
  mac.renderPanel.fire("keydown", { key: "ˆ", altKey: true, metaKey: true });
  mac.renderPanel.fire("keydown", { key: "s", ctrlKey: true, altKey: true });
  mac.renderPanel.fire("keydown", { key: "l", metaKey: true });
  assert.deepEqual(mac.inputs, []);
  const other = surface();
  other.renderPanel.fire("keydown", { key: "f", altKey: true });
  other.renderPanel.fire("keydown", { key: "e", ctrlKey: true, altKey: true });
  other.renderPanel.fire("keydown", { key: "l", ctrlKey: true });
  assert.deepEqual(other.inputs, []);
});

function captureField() {
  return fakeTarget({ value: "", focus() {}, setSelectionRange() {} });
}

test("a composed word is sent once, when it is finished", () => {
  const field = captureField();
  const { inputs, renderPanel } = surface({ keyboardCapture: field });
  field.fire("compositionstart");
  for (const [key, text] of [["n", "ｎ"], ["i", "に"]]) {
    const press = renderPanel.fire("keydown", { key, isComposing: true, keyCode: 229 });
    assert.equal(press.defaultPrevented, false, "the word is composed in the field");
    field.value = text;
    field.fire("input", { isComposing: true, inputType: "insertCompositionText" });
    // An earlier input that returns now gives the field the focus again.
    focusKeyboardField(field);
    assert.equal(field.value, text, "the word that is being composed stays");
  }
  renderPanel.fire("keydown", { key: "Enter", isComposing: true, keyCode: 229 });
  field.value = "日";
  field.fire("compositionend", { data: "日" });
  // Firefox reports the finished word once more; Safari its Enter.
  field.value = "日";
  field.fire("input", { inputType: "insertCompositionText" });
  renderPanel.fire("keydown", { key: "Enter", keyCode: 229 });
  assert.deepEqual(inputs, [writes("日")]);
  assert.equal(field.value, "");

  field.fire("compositionstart");
  field.fire("compositionend", { data: "" });
  assert.deepEqual(inputs, [writes("日")], "a word that was given up is not sent");
});

test("an accent key and its letter are sent as one character", () => {
  const field = captureField();
  const { inputs, renderPanel } = surface({ keyboardCapture: field });
  assert.equal(renderPanel.fire("keydown", { key: "Dead" }).defaultPrevented, false);
  assert.equal(renderPanel.fire("keydown", { key: "e" }).defaultPrevented, false, "the field joins them");
  field.value = "é";
  field.fire("input", { inputType: "insertText" });
  assert.deepEqual(inputs, [writes("é")]);
  assert.ok(renderPanel.fire("keydown", { key: "e" }).defaultPrevented);
  assert.deepEqual(inputs, [writes("é"), writes("e")]);
});

for (const [name, bind] of [["Home", bindDesk], ["Browser", bindBrowserInputSurface]]) {
  test(`${name} forwards every editing and navigation key once`, () => {
    const { inputs, renderPanel } = surface({ bind });
    const keys = ["Enter", "Backspace", "Delete", "Escape", "Tab", "ArrowUp", "ArrowDown",
      "ArrowLeft", "ArrowRight", "Home", "End", "PageUp", "PageDown"];
    for (const key of keys) assert.ok(renderPanel.fire("keydown", { key }).defaultPrevented, key);
    assert.deepEqual(inputs, keys.map(key => ({ type: "key", key })));
  });

  test(`${name} sends physical keys once and keeps input method text separate`, () => {
    const field = captureField();
    const { inputs, renderPanel } = surface({ bind, keyboardCapture: field });
    const letter = { key: "A", code: "KeyQ", shiftKey: true };
    assert.ok(renderPanel.fire("keydown", letter).defaultPrevented);
    field.fire("compositionstart");
    assert.equal(renderPanel.fire("keydown", { ...letter, isComposing: true }).defaultPrevented, false);
    field.value = "中";
    field.fire("compositionend", { data: "中" });
    field.fire("input", { inputType: "insertCompositionText" });
    assert.deepEqual(inputs, [
      { ...writes("A"), press: { code: "KeyQ", shift: true, repeat: false } },
      writes("中"),
    ]);
  });

  test(`${name} keeps emoji, AltGr, Option and code-less typing on the text path`, () => {
    const { inputs, renderPanel } = surface({ bind, optionWritesText: true });
    for (const event of [{ key: "😀", code: "KeyD" }, { key: "@", code: "KeyL", altKey: true },
      { key: "€", code: "KeyE", ...withAltGraph }, { key: "a", code: "" }]) {
      renderPanel.fire("keydown", event);
    }
    renderPanel.fire("keydown", { key: "©", code: "KeyC" });
    renderPanel.fire("keydown", { key: "𐐀", code: "KeyA" });
    renderPanel.fire("keydown", { key: "b", code: "x".repeat(17) });
    renderPanel.fire("keydown", { key: "l", code: "KeyL", ctrlKey: true });
    assert.deepEqual(inputs, ["😀", "@", "€", "a", "©", "𐐀", "b"].map(writes));
  });
}
