// Copy or Share of a People invite that fails shows the message, in every language.
import assert from "node:assert/strict";
import test from "node:test";
import { paintFrame } from "../capsules/home/browser/home-frame.js";
import { encodeQrCode } from "../capsules/home/browser/qr-code.js";
import { photo } from "./lib/code-photo.mjs";
import { drawInvite } from "../capsules/home/browser/home-invite.js";

const MAYA = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const MESSAGE = `Maya invites you to write to each other on Home.\n${MAYA}`;

function element(tag, doc) {
  const node = {
    tag,
    ownerDocument: doc,
    textContent: "",
    children: [],
    style: {},
    dir: "",
    alt: "",
    src: "",
    id: "",
    type: "",
    disabled: false,
    hidden: false,
    className: "",
    dataset: {},
    appendChild(child) {
      const idx = this.children.indexOf(child);
      if (idx !== -1) this.children.splice(idx, 1);
      this.children.push(child);
      return child;
    },
    append(...nodes) {
      this.children.push(...nodes);
    },
    replaceChildren(...nodes) {
      this.children = [...nodes];
    },
    removeAttribute(name) {
      delete this[name];
    },
    setAttribute(name, value) {
      this[name] = value;
    },
    getAttribute(name) {
      return Object.prototype.hasOwnProperty.call(this, name) ? this[name] : null;
    },
    contains(target) {
      if (this === target) return true;
      return this.children.some((child) => child.contains && child.contains(target));
    },
  };
  return node;
}

function panel() {
  const doc = {
    activeElement: null,
    createElement: (tag) => element(tag, doc),
    defaultView: {
      matchMedia: () => ({ matches: false }),
      navigator: {},
    },
  };
  const root = element("section", doc);
  root.dataset = { app: "people" };
  return root;
}

function find(node, tag) {
  if (!node || typeof node !== "object") return [];
  return [...(node.tag === tag ? [node] : []), ...(node.children || []).flatMap((child) => find(child, tag))];
}

test("a failed copy in German still shows the invite", async () => {
  const { elastosWords } = globalThis;
  elastosWords.set("de");
  try {
    const root = panel();
    paintFrame(
      root,
      { revision: 1, nodes: [{ kind: "code", text: MESSAGE }] },
      null,
      async () => {},
      () => true,
      null,
      null,
      null,
      async () => {
        throw new Error("no");
      },
      drawInvite,
    );
    const [button] = find(root, "button");
    const shown = find(root, "pre")[0];
    assert.ok(button, "the invite has a copy button");
    assert.ok(shown, "the invite keeps the message");
    assert.equal(shown.hidden, true);
    await button.onclick();
    assert.equal(shown.hidden, false);
  } finally {
    elastosWords.set("en");
  }
});

test("typing, sending and choosing another photo each cancel the earlier invite scan", async (t) => {
  const root = panel();
  const doc = root.ownerDocument;
  doc.defaultView.matchMedia = () => ({ matches: true });
  const parent = new EventTarget();
  const wrap = Object.assign(element("div", doc), { parentElement: parent });
  const status = element("span", doc);
  const field = { value: "", dispatchEvent: (event) => parent.dispatchEvent(event) };
  let focuses = 0;
  const send = { focus() { focuses += 1; } };
  parent.querySelector = () => ({ querySelector: (name) => name === "button" ? send : field });
  drawInvite({ wrap, status, text: MESSAGE, button: element("button", doc), shown: element("pre", doc) });
  const [file] = find(wrap, "input");

  // Let each image finish decoding on demand. The real QR reader reads its dots.
  const paper = {
    fillRect() {},
    drawImage(image) { this.image = image; },
    getImageData() { return photo(encodeQrCode(this.image.address)); },
  };
  globalThis.document = { createElement: () => ({ getContext: () => paper }) };
  t.after(() => { delete globalThis.document; });
  const scan = (address = MAYA) => {
    const { promise, resolve } = Promise.withResolvers();
    doc.createElement = () => ({ address, decode: () => promise });
    file.files = [new Blob()];
    const done = file.onchange();
    return () => { resolve(); return done; };
  };
  for (const event of ["input", "submit"]) {
    const finish = scan();
    field.value = event === "input" ? "my address" : "";
    parent.dispatchEvent(new Event(event));
    assert.equal(status.textContent, "");
    await finish();
    assert.equal(field.value, event === "input" ? "my address" : "", event);
    assert.equal(status.textContent, "");
    assert.equal(focuses, 0);
  }

  const first = scan("an older address");
  const second = scan();
  await second();
  assert.equal(field.value, MAYA);
  assert.equal(focuses, 1);
  const scanned = status.textContent;
  await first();
  assert.equal(field.value, MAYA);
  assert.equal(status.textContent, scanned);
  assert.equal(focuses, 1);
});
