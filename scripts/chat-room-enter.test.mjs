import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test, { afterEach } from "node:test";
import { createPainter } from "../capsules/home/browser/gui/screen/paint.js";

const before = { document: globalThis.document, window: globalThis.window };
afterEach(() => {
  for (const [key, value] of Object.entries(before)) {
    if (value === undefined) delete globalThis[key];
    else globalThis[key] = value;
  }
});

const screens = readFileSync(new URL("../capsules/chat-room/app/screens.jsonl", import.meta.url), "utf8");
const community = screens.trim().split("\n").map(line => JSON.parse(line)).find(screen => screen.name === "community");

const DESKTOP = { screen: { width: 1440, height: 900 }, coarse: false };
const PHONE = { screen: { width: 390, height: 844 }, coarse: true };
const PHONE_SIDEWAYS = { screen: { width: 844, height: 390 }, coarse: true };

// Home draws the real form and field from Chat's component screen.
function loadChat({ screen, coarse, formFactor }) {
  const nodes = [];
  function createElement(tag) {
    const classes = new Set();
    const node = {
      tag, dataset: {}, style: {}, children: [], value: "", scrollHeight: 34, listeners: new Map(),
      classList: { add: name => classes.add(name), toggle: (name, on) => on ? classes.add(name) : classes.delete(name) },
      setAttribute(name, value) { this[name] = value; },
      removeAttribute(name) { delete this[name]; },
      addEventListener(type, callback) { this.listeners.set(type, callback); },
      append(...items) { for (const item of items) { item.parent = this; this.children.push(item); } },
      insertBefore(item) { this.append(item); },
      contains(item) { return item === this || this.children.some(child => child.contains(item)); },
      closest(selector) {
        if (selector === tag || classes.has(selector.slice(1))) return this;
        return this.parent?.closest(selector);
      },
      getRootNode() { return document; },
    };
    nodes.push(node);
    return node;
  }
  globalThis.document = { createElement, documentElement: { dataset: { elFormFactor: formFactor } } };
  globalThis.window = { screen, matchMedia: () => ({ matches: coarse }) };
  const sent = [], submits = [];
  const elements = community.elements.filter(item => /^write-\d+$|^text$/.test(item.id));
  const painter = createPainter(createElement("main"), {
    app: "chat-room", over: createElement("aside"), drawn: () => 1, did: async what => { if (what.form_sent) sent.push(what.form_sent); },
  });
  painter.apply({ elements, order: elements.map(item => item.id) });
  const get = tag => nodes.find(node => node.tag === tag);
  const form = get("form"), input = get("textarea"), send = get("button");
  assert.equal(send.textContent, "Send");
  form.querySelector = selector => selector === 'button[type="submit"]' ? send : null;
  form.requestSubmit = button => {
    submits.push(button);
    form.listeners.get("submit")({ preventDefault() {} });
  };
  input.value = "Hello";
  const keydown = input.listeners.get("keydown");
  assert.ok(keydown, "the composer listens for keydown");
  const press = (extra = {}) => {
    let prevented = false;
    const event = {
      key: "Enter", shiftKey: false, altKey: false, ctrlKey: false, metaKey: false,
      isComposing: false, keyCode: 13, preventDefault() { prevented = true; }, ...extra,
    };
    keydown(event);
    form.listeners.get("keydown")(event);
    return prevented;
  };
  return { press, submits, send, sent };
}

test("Enter sends through the Send button on a desktop screen", () => {
  const chat = loadChat(DESKTOP);
  assert.equal(chat.press(), true);
  assert.deepEqual(chat.submits, [chat.send]);
  assert.deepEqual(chat.sent, [["write-4", [{ id: "text", value: { text: "Hello" } }]]]);
});

test("Shift+Enter, IME Enter and a disabled Send keep the message", () => {
  const chat = loadChat(DESKTOP);
  chat.press({ shiftKey: true });
  chat.press({ isComposing: true });
  chat.press({ keyCode: 229 });
  chat.send.disabled = true;
  chat.press();
  assert.equal(chat.submits.length, 0);
  assert.deepEqual(chat.sent, []);
});

test("a phone's Return adds a line before the shell names the form factor", () => {
  for (const device of [PHONE, PHONE_SIDEWAYS]) {
    const chat = loadChat(device);
    assert.equal(chat.press(), false, JSON.stringify(device.screen));
    assert.equal(chat.submits.length, 0, JSON.stringify(device.screen));
  }
});

test("the shell's form factor decides once it is set", () => {
  const phone = loadChat({ ...DESKTOP, formFactor: "phone" });
  assert.equal(phone.press(), false);
  assert.equal(phone.submits.length, 0);
  const desktop = loadChat({ ...PHONE, formFactor: "desktop" });
  assert.equal(desktop.press(), true);
  assert.equal(desktop.submits.length, 1);
});

test("the form shortcut sends the Chat draft once", () => {
  const chat = loadChat(DESKTOP);
  assert.equal(chat.press({ ctrlKey: true, metaKey: true }), true);
  assert.deepEqual(chat.sent, [["write-4", [{ id: "text", value: { text: "Hello" } }]]]);
});
