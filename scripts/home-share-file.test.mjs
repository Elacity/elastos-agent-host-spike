import assert from "node:assert/strict";
import test from "node:test";
import { createHomeShareSheet, SHARE_GUARD_MS } from "../capsules/home/browser/home-share-file.js";

function makeDoc() {
  const doc = {
    activeElement: null,
    createTextNode: (text) => ({ nodeType: 3, textContent: String(text) }),
    createElement(tag) {
      const node = {
        tag, ownerDocument: doc, className: "", id: "", type: "", value: "", placeholder: "",
        disabled: false, hidden: false, tabIndex: 0, open: false, innerHTML: "",
        dataset: {}, style: {}, attrs: {}, children: [], listeners: {},
        get textContent() {
          if (this._text !== undefined && this.children.length === 0) return this._text;
          return this.children.map((c) => c.textContent ?? "").join("");
        },
        set textContent(v) {
          this._text = String(v);
          this.children = [];
        },
        setAttribute(k, v) { this.attrs[k] = String(v); },
        getAttribute(k) { return this.attrs[k] ?? null; },
        removeAttribute(k) { delete this.attrs[k]; },
        append(...items) {
          for (const item of items) {
            this.children.push(typeof item === "string" ? doc.createTextNode(item) : item);
          }
        },
        appendChild(item) { this.append(item); },
        prepend(...items) {
          const wrapped = items.map((item) => (typeof item === "string" ? doc.createTextNode(item) : item));
          this.children.unshift(...wrapped);
        },
        replaceChildren(...items) {
          this._text = undefined;
          this.children = items.map((item) => (typeof item === "string" ? doc.createTextNode(item) : item));
        },
        addEventListener(type, fn) { (this.listeners[type] ||= []).push(fn); },
        fire(type, extra = {}) {
          const event = { type, isTrusted: true, target: this, preventDefault() {}, ...extra };
          for (const fn of this.listeners[type] || []) fn(event);
        },
        focus() { doc.activeElement = this; },
        showModal() { this.open = true; },
        close() {
          if (!this.open) return;
          this.open = false;
          this.fire("close");
        },
        matches(sel) {
          if (sel === "[role=radio]") return this.attrs.role === "radio";
          if (sel === "[role=radio]:not([hidden])") return this.attrs.role === "radio" && !this.hidden;
          if (sel === "[data-share-send]") return this.dataset.shareSend !== undefined;
          if (sel === "[data-share-honest]") return this.dataset.shareHonest !== undefined;
          if (sel === "[data-share-note]") return this.dataset.shareNote !== undefined;
          if (sel === ".home-share-field") return this.className.split(" ").includes("home-share-field");
          if (sel === ".home-share-status") return this.className.split(" ").includes("home-share-status");
          if (sel === ".home-share-send") return this.className.split(" ").includes("home-share-send");
          if (sel === ".home-share-stop") return this.className.split(" ").includes("home-share-stop");
          if (sel === ".home-share-file" || sel === ".home-share-back") return this.className === sel.slice(1);
          return false;
        },
        querySelectorAll(selector) {
          const parts = selector.split(",").map((s) => s.trim());
          const found = [];
          const walk = (n) => {
            for (const c of n.children || []) {
              if (c.matches && parts.some((p) => c.matches(p))) found.push(c);
              walk(c);
            }
          };
          walk(this);
          return found;
        },
        querySelector(selector) { return this.querySelectorAll(selector)[0] || null; },
      };
      return node;
    },
  };
  return doc;
}

test("the sharing sheet keeps the pending recipient while sending", async () => {
  const doc = makeDoc();
  const dialog = doc.createElement("dialog");
  let clock = 0;
  let resolveSend;
  const requests = [];
  const sheet = createHomeShareSheet({
    dialog,
    now: () => clock,
    newRequestId: () => "share-1",
    windowRef: { performance: { now: () => clock }, crypto: { randomUUID: () => "1" } },
    fetchJson: async (url, init) => {
      const body = JSON.parse(init.body);
      requests.push({ url, body });
      if (url.endsWith("/look")) {
        return {
          schema: "elastos.home.share-file/v1",
          file: { uri: "localhost://Users/me/a.txt", name: "a.txt", size_bytes: 10, revision: "r1" },
          people: [{ id: "did:ann", name: "Ann" }, { id: "did:bob", name: "Bob" }],
          access: [],
          everyone: null,
        };
      }
      if (url.endsWith("/send")) {
        return new Promise((resolve) => { resolveSend = resolve; });
      }
      throw new Error(`unexpected ${url}`);
    },
  });
  const closed = sheet.open({ uri: "localhost://Users/me/a.txt" });
  await new Promise(setImmediate);
  clock += SHARE_GUARD_MS + 10;

  const [ann, bob] = dialog.querySelectorAll("[role=radio]");
  ann.fire("click");
  const sendBtn = dialog.querySelector("[data-share-send]");
  assert.equal(sendBtn.textContent, "Send to Ann");

  sendBtn.fire("click");
  assert.equal(sendBtn.textContent, "Sending to Ann…");
  assert.equal(ann.disabled, true);
  assert.equal(bob.disabled, true);

  // Attempting to select Bob by click or keyboard while sending must not change the displayed recipient.
  bob.fire("click");
  ann.focus();
  const group = dialog.children.flatMap((n) => n.children || []).flatMap((n) => n.children || [])
    .find((n) => n.attrs?.role === "radiogroup");
  group.fire("keydown", { key: "ArrowRight" });
  assert.equal(ann.getAttribute("aria-checked"), "true");
  assert.equal(bob.getAttribute("aria-checked"), "false");
  assert.equal(sendBtn.textContent, "Sending to Ann…");
  assert.match(dialog.querySelector("[data-share-honest]").textContent, /Ann/);
  assert.doesNotMatch(dialog.querySelector("[data-share-honest]").textContent, /Bob/);

  resolveSend({ schema: "elastos.home.share-file/v1", name: "Ann", arrived: true });
  await new Promise(setImmediate);
  assert.equal(requests.at(-1).body.person, "did:ann");
  assert.match(dialog.textContent, /Sent to Ann/);
  sheet.close();
  assert.deepEqual(await closed, { changed: true });
});

test("returning to the sharing list after a send unlocks the next file", async () => {
  const dialog = makeDoc().createElement("dialog");
  const schema = "elastos.home.share-file/v1";
  const files = ["a.txt", "b.txt"].map(name => ({ name, uri: "localhost://Users/me/" + name, access: [] }));
  const people = [{ id: "ann", name: "Ann" }, { id: "bob", name: "Bob" }];
  const sent = [];
  let clock = 0;
  const ready = async () => { await new Promise(setImmediate); clock += SHARE_GUARD_MS + 1; };
  const sheet = createHomeShareSheet({
    dialog, now: () => clock, newRequestId: () => "share-" + sent.length,
    fetchJson: async (url, init) => {
      const body = JSON.parse(init.body);
      if (url.endsWith("/list")) return { schema, files };
      if (url.endsWith("/look")) {
        const file = files.find(item => item.uri === body.uri);
        return { schema, file: { ...file, revision: "r1", size_bytes: 10 }, access: [], people };
      }
      assert.ok(url.endsWith("/send"));
      sent.push(body);
      return { schema, name: people.find(item => item.id === body.person).name, arrived: true };
    },
  });
  const closed = sheet.openList();
  await ready();
  for (const [index, person] of people.entries()) {
    dialog.querySelectorAll(".home-share-file")[index].fire("click");
    await ready();
    const choice = dialog.querySelectorAll("[role=radio]")[index];
    const note = dialog.querySelector("[data-share-note]");
    assert.equal(choice.disabled, false);
    assert.equal(note.disabled, false);
    assert.equal(note.value, "");
    choice.fire("click");
    note.value = "For " + person.name;
    dialog.querySelector("[data-share-send]").fire("click");
    assert.equal(note.disabled, true);
    dialog.querySelector(".home-share-back").fire("click");
    await ready();
    assert.ok(dialog.textContent.includes("Sent to " + person.name));
    assert.equal(sent[index].uri, files[index].uri);
    assert.equal(sent[index].person, person.id);
    assert.equal(sent[index].note, note.value);
    dialog.querySelector(".home-share-back").fire("click");
    await ready();
  }
  sheet.close();
  assert.deepEqual(await closed, { changed: true });
});
