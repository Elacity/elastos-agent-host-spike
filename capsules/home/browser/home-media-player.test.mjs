import assert from "node:assert/strict";
import test from "node:test";
import { createHomeMediaPlayer } from "./home-media-player.js";

function stage() {
  const urls = { made: [], ended: [] };
  const node = (tag) => ({
    tag, children: [], attributes: new Map(), listeners: {}, hidden: false, open: false, style: {}, text: "",
    get textContent() { return this.text + this.children.map((child) => child.textContent).join(""); },
    set textContent(value) { this.text = value; this.children = []; },
    append(...children) { for (const child of children) { child.parent = this; this.children.push(child); } },
    appendChild(child) { this.append(child); },
    insertBefore(child, other) { child.parent = this; this.children.splice(this.children.indexOf(other), 0, child); },
    replaceChildren() { this.children = []; this.text = ""; },
    remove() { if (this.parent) this.parent.children = this.parent.children.filter((child) => child !== this); },
    setAttribute(name, value) { this.attributes.set(name, String(value)); },
    removeAttribute(name) { this.attributes.delete(name); delete this[name]; },
    addEventListener(type, listener) { this.listeners[type] = listener; },
    showModal() { this.open = true; },
    close() { this.open = false; this.listeners.close?.(); },
    focus() { documentRef.active = this; },
    pause() { this.paused = true; },
    load() {},
  });
  const documentRef = { createElement: node, createTextNode: (text) => ({ textContent: text }), body: node("body") };
  const urlRef = {
    createObjectURL(blob) { urls.made.push(blob); return `blob:${urls.made.length}`; },
    revokeObjectURL(url) { urls.ended.push(url); },
  };
  const player = createHomeMediaPlayer({ documentRef, urlRef });
  const dialog = () => documentRef.body.children.at(-1);
  const part = (tag) => dialog()?.children.find((child) => child.tag === tag);
  return { player, urls, documentRef, dialog, part };
}

test("Home plays a film in a dialog of its own and ends everything with it", async () => {
  const { player, urls, documentRef, dialog, part } = stage();
  await player.play({ name: "sea‮.mp4", mediaType: "video/mp4", load: async () => "bytes" });
  assert.equal(dialog().open, true);
  assert.equal(part("h1").textContent, "sea�.mp4");
  const film = part("video");
  assert.deepEqual([film.src, film.controls, urls.made], ["blob:1", true, ["bytes"]]);
  assert.equal(part("p").hidden, true);
  part("button").listeners.click();
  assert.deepEqual([film.paused, urls.ended, documentRef.body.children.length], [true, ["blob:1"], 0]);
});

test("Escape while the file is on its way ends the way", async () => {
  const { player, urls, dialog, documentRef } = stage();
  let arrived, signal;
  const playing = player.play({ name: "a.mp3", mediaType: "audio/mpeg",
    load: (given) => { signal = given; return new Promise((resolve) => { arrived = resolve; }); } });
  dialog().close();
  arrived("late");
  await playing;
  assert.deepEqual([signal.aborted, urls.made, documentRef.body.children.length], [true, [], 0]);
});

test("A file that does not come or does not play says so in words", async () => {
  const { player, part } = stage();
  await player.play({ name: "a.mp3", mediaType: "audio/mpeg", load: async () => { throw new Error("503"); } });
  assert.match(part("p").textContent, /could not be loaded/);
  await player.play({ name: "a.wmv", mediaType: "video/x-ms-wmv", load: async () => "x" });
  part("video").listeners.error();
  assert.match(part("p").textContent, /can't play this kind of file/);
  assert.equal(part("video"), undefined);
});

test("A second film takes the place of the first, and only films and sounds play", async () => {
  const { player, urls, documentRef } = stage();
  await player.play({ name: "one", mediaType: "video/mp4", load: async () => 1 });
  await player.play({ name: "two", mediaType: "video/mp4", load: async () => 2 });
  assert.deepEqual([documentRef.body.children.length, urls.ended], [1, ["blob:1"]]);
  await assert.rejects(player.play({ name: "x", mediaType: "text/html", load: async () => 3 }), TypeError);
  player.close();
  assert.equal(documentRef.body.children.length, 0);
});
