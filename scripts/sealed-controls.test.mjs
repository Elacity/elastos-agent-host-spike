import assert from "node:assert/strict";
import { setImmediate as tick } from "node:timers/promises";
import test from "node:test";
import { makeTripPage, twoPageTests } from "./lib/two-page-controls.mjs";
import { registerHooks } from "node:module";
import { keptWords } from "../capsules/home/browser/gui/screen/again.js";
import { mountScreen } from "../capsules/home/browser/gui/screen/mount.js";
import { createNews } from "../capsules/home/browser/gui/screen/news.js";
import { Refused } from "../capsules/home/browser/gui/screen/link.js";
import { bringFiles } from "../capsules/home/browser/gui/screen/sheet.js";
import { createPainter } from "../capsules/home/browser/gui/screen/paint.js";
import { createHand, createRows, createWait } from "../capsules/home/browser/gui/screen/rows.js";
import { button, createHome, element, field, group, rowOf, rowsOf } from "./lib/app-screen-fixture.mjs";

// Enough of the page to run Home's real event handlers without a device.
class Part extends EventTarget {
  constructor(tag) { super(); this.tag = tag; }
  children = [];
  dataset = {};
  style = { setProperty: (name, value) => { this.style[name] = value; } };
  classList = { add() {}, toggle() {}, remove() {} };
  value = "";
  isConnected = true;
  setAttribute(key, value) {
    this[key] = String(value);
    if (key === "data-page") this.dataset.page = String(value);
  }
  getAttribute(key) { return this[key]; }
  removeAttribute(key) { delete this[key]; }
  append(...items) {
    for (const item of items) if (item instanceof Part) item.parent = this;
    this.children.push(...items);
  }
  after(node) {
    const siblings = this.parent.children;
    this.parent.insertBefore(node, siblings[siblings.indexOf(this) + 1]);
  }
  scrollIntoView() {}
  querySelectorAll(tag) {
    return this.children.flatMap(child => child.tag === tag ? [child] : child.querySelectorAll?.(tag) || []);
  }
  replaceChildren(...items) { this.children = items; }
  insertBefore(node, before) { node.parent = this; this.children.splice(before ? this.children.indexOf(before) : this.children.length, 0, node); }
  getRootNode() { return document; }
  contains(node) { return !!this.find((it) => it === node); }
  find(test) {
    if (test(this)) return this;
    for (const child of this.children) {
      const match = child.find?.(test);
      if (match) return match;
    }
  }
  remove() {
    this.isConnected = false;
    if (this.parent) this.parent.children = this.parent.children.filter((it) => it !== this);
  }
  getBoundingClientRect() { return { height: 44 }; }
  scrollTo(left, top) { Object.assign(this, { scrollLeft: left, scrollTop: top }); }
  focus() { document.activeElement = this; }
  setPointerCapture(id) { this.pointer = id; }
  emit(name, data = {}) {
    return this.dispatchEvent(Object.assign(new Event(name, { cancelable: true }), data));
  }
}

function draw(app, elements, microphone = true, more = {}) {
  globalThis.document = {
    createElement: (tag) => new Part(tag), createElementNS: (_, tag) => new Part(tag),
    featurePolicy: { allowsFeature: (feature) => microphone && feature === "microphone" },
  };
  const root = new Part("main");
  const events = [];
  const tools = {
    app, over: new Part("aside"), width: () => "wide", seen: () => ({ front: true }),
    layers: { ends: () => () => {}, open: (box, options) => {
      tools.sheet = box;
      options.first?.()?.focus();
      options.reads?.[1](true);
    }, close() {} },
    menus: { open(menu) { tools.menu = menu; }, close() { tools.menu?.closed?.(); } },
    drawn: () => 1, did: async (what) => events.push(what), bring: (...data) => events.push(data), tell: (text) => events.push(text),
    ...more,
  };
  const painter = createPainter(root, tools);
  painter.apply({ order: elements.map((it) => it.id), elements });
  return { root, events, tools, painter };
}

const lines = (id, parent) => [
  element(parent, "form", { label: parent, enabled: true, send_label: "Send" }),
  element(id, "field", field(id, { kind: "lines", value: "draft" }), { parent }),
];

test("Chat paste uses the active file button, including from More, and leaves plain text alone", () => {
  const { root, tools, events } = draw("chat-room", [
    ...lines("text", "write"),
    element("attach-8", "file_button", { label: "Attach", enabled: true, pick: "one_file" }),
    element("more", "button", button("More", { menu: "more-menu" })),
    element("more-menu", "menu", { label: "More", items: [] }),
  ]);
  const input = root.find((node) => node.tag === "textarea");
  const file = new File(["abc"], "image.png", { type: "image/png" });
  assert.equal(input.emit("paste", { clipboardData: { files: [] } }), true);
  assert.equal(input.emit("paste", { clipboardData: { files: [file] } }), false);
  assert.deepEqual(events, [["attach-8", null, [file]]]);
  root.find((node) => node.dataset.id === "more").emit("click");
  const item = tools.menu.items.find((item) => item.label === "Paste a file or picture");
  assert.ok(item);
  tools.menu.chosen(item);
  const target = document.activeElement;
  target.emit("paste", { clipboardData: { files: [file, file] } });
  assert.equal(events.length, 1);
  target.emit("paste", { clipboardData: { files: [file] } });
  assert.deepEqual(events[1], events[0]);
});

test("the Library separator clamps the pointer and steps by 16 with the keyboard", () => {
  const split = [
    element("split", "split", { side_label: "Places", main_label: "Files", main_shown: true }),
    element("side", "group", group("column"), { parent: "split" }),
    element("main", "group", group("column"), { parent: "split" }),
  ];
  const { root, painter } = draw("library", split);
  const handle = root.find((node) => node.role === "separator");
  assert.ok(handle);
  assert.equal(handle["aria-valuenow"], "220");
  handle.emit("keydown", { key: "ArrowRight" });
  assert.equal(handle["aria-valuenow"], "236");
  handle.emit("pointerdown", { pointerId: 1, clientX: 236, button: 0 });
  handle.emit("pointermove", { pointerId: 1, clientX: 400 });
  assert.equal(handle["aria-valuenow"], "320");
  handle.emit("pointermove", { pointerId: 1, clientX: 0 });
  assert.equal(handle["aria-valuenow"], "180");
  handle.emit("pointerup", { pointerId: 1 });
  handle.emit("pointermove", { pointerId: 1, clientX: 400 });
  assert.equal(handle["aria-valuenow"], "180");
  painter.clear();
  painter.apply({ order: split.map((it) => it.id), elements: split });
  assert.equal(root.find((it) => it.role === "separator")["aria-valuenow"], "180");
  assert.equal(root.children[0].style["--s-side-width"], "180px");
});

test("dictation asks before starting, reports text, and discards late results", async () => {
  let voice;
  const calls = [];
  globalThis.SpeechRecognition = class {
    start() { calls.push("start"); voice = this; }
    abort() { calls.push("abort"); }
  };
  navigator.mediaDevices = { getUserMedia: async () => {
    calls.push("asked");
    return { getTracks: () => [{ stop: () => calls.push("released") }] };
  } };
  const { root, tools, events, painter } = draw("assistant", lines("question", "composer"));
  const button = root.find((node) => node.textContent === "Dictate");
  assert.ok(button);
  button.emit("click");
  assert.deepEqual(calls, []);
  tools.sheet.find((node) => node.textContent === "Use microphone").emit("click");
  await tick();
  assert.deepEqual(calls, ["asked", "released", "start"]);
  const result = voice.onresult;
  result({ resultIndex: 0, results: [{ isFinal: true, 0: { transcript: "words" } }] });
  painter.clear();
  result({ resultIndex: 1, results: [{}, { isFinal: true, 0: { transcript: "late" } }] });
  assert.deepEqual(events, [{ typed: ["question", "draft words"] }]);
  assert.equal(calls.at(-1), "abort");
});

async function startDictation(t, onAbort = () => {}) {
  let voice;
  const speech = globalThis.SpeechRecognition;
  const devices = navigator.mediaDevices;
  const page = globalThis.document;
  t.after(() => {
    painter.clear();
    globalThis.SpeechRecognition = speech;
    navigator.mediaDevices = devices;
    globalThis.document = page;
  });
  globalThis.SpeechRecognition = class {
    start() { voice = this; }
    abort() { onAbort(); }
  };
  navigator.mediaDevices = { getUserMedia: async () => ({ getTracks: () => [] }) };
  const home = createHome();
  home.present(lines("question", "composer"));
  const { root, tools, painter } = draw("assistant", home.elements);
  tools.did = async (what) => home.hear({ did: { window: 0, what } }).ok;
  // A delayed view can still show the last draft, even after Home accepted more.
  let draft = home.elements[1];
  const show = (change, revision) => {
    draft = { ...draft, body: { field: { ...draft.body.field, ...change } } };
    painter.apply({ elements: [draft], revision });
  };
  const input = root.find((node) => node.tag === "textarea");
  const mic = root.find((node) => node.textContent === "Dictate");
  mic.emit("click");
  tools.sheet.find((node) => node.textContent === "Use microphone").emit("click");
  await tick();
  const say = (transcript) => voice.onresult({ resultIndex: 0, results: [{ isFinal: true, 0: { transcript } }] });
  return { home, input, mic, say, show, tools };
}

test("Assistant keeps listening through a label change and an older draft echo", async (t) => {
  let aborts = 0;
  const { home, input, mic, say, show } = await startDictation(t, () => aborts++);
  say("first");
  say("second");
  await tick();
  assert.deepEqual(home.of("typed"), [["question", "draft first"], ["question", "draft first second"]]);
  show({ value: home.of("typed")[0][1] });
  assert.equal(input.value, "draft first second");
  assert.equal(mic.textContent, "Stop dictation");
  assert.equal(aborts, 0);
  show({ value: home.of("typed")[1][1] });
  say("third");
  show({ label: "Your next question" });
  assert.equal(input.value, "draft first second third");
  assert.equal(aborts, 0);
  input.value += "!";
  input.emit("input");
  say("fourth");
  show({ value: home.of("typed")[2][1] });
  assert.equal(input.value, "draft first second third! fourth");
  assert.equal(aborts, 0);
  show({ value: "another draft" });
  assert.equal(input.value, "another draft");
  assert.equal(aborts, 1);
  say("late");
  assert.equal(home.of("typed").length, 4);
});

test("Assistant stops when the app restores the original draft after an echo", async (t) => {
  const { home, input, mic, say, show } = await startDictation(t);
  say("first");
  say("second");
  show({ value: "draft first" });
  assert.equal(input.value, "draft first second");
  show({ value: "draft" });
  assert.equal(input.value, "draft");
  assert.equal(mic.textContent, "Dictate");
  say("late");
  assert.equal(home.of("typed").length, 2);
});

test("Assistant keeps the next words when a typed reply is lost before its echo", async (t) => {
  const { home, input, mic, say, show, tools } = await startDictation(t);
  const deliver = tools.did;
  tools.did = async (what) => {
    await deliver(what);
    throw new Error("reply lost");
  };
  say("first");
  await tick();
  tools.did = deliver;
  say("second");
  assert.deepEqual(home.of("typed"), [["question", "draft first"], ["question", "draft first second"]]);
  show({ value: "draft first" });
  assert.equal(input.value, "draft first second");
  assert.equal(mic.textContent, "Stop dictation");
  show({ value: "draft first second" });
  say("third");
  assert.equal(home.of("typed")[2][1], "draft first second third");
});

test("Assistant keeps the last shown draft and at most 64 previous reports", async (t) => {
  const { home, input, mic, say, show } = await startDictation(t);
  for (let i = 1; i <= 65; i++) say(String(i));
  const reports = home.of("typed");
  show({ label: "Your next question" });
  assert.equal(input.value, reports[64][1]);
  show({ value: reports[0][1] });
  assert.equal(input.value, reports[64][1]);
  say("66");
  say("67");
  show({ value: reports[1][1] });
  assert.equal(input.value, reports[1][1]);
  assert.equal(mic.textContent, "Dictate");
});

test("Home's opaque Assistant frame shows the question without a permanent microphone warning", (t) => {
  globalThis.parent = {};
  globalThis.origin = "null";
  t.after(() => { delete globalThis.parent; delete globalThis.origin; });
  const { root } = draw("assistant", lines("question", "composer"), false);
  assert.equal(root.find((node) => node.tag === "textarea").value, "draft");
  assert.ok(!root.find((node) => node.textContent === "Dictate" || node.role === "status"));
});

test("Chat checks the conversation again after the paste menu opens", () => {
  const target = (n) => element("attach-" + n, "file_button", { enabled: true, pick: "many_files" });
  const { root, tools, events, painter } = draw("chat-room", [
    ...lines("text", "write"), target(1),
    element("more", "button", button("More", { menu: "more-menu" })),
    element("more-menu", "menu", { label: "More", items: [] }),
  ]);
  root.find((node) => node.dataset.id === "more").emit("click");
  tools.menu.chosen(tools.menu.items[0]);
  painter.apply({ order: ["write", "text", "attach-2"], elements: [target(2)] });
  const file = new File(["x"], "a.txt");
  document.activeElement.emit("paste", { clipboardData: { files: [file] } });
  assert.deepEqual(events, []);
  const item = { kind: "file", getAsFile: () => file };
  root.find((it) => it.tag === "textarea").emit("paste", { clipboardData: { items: [item] } });
  assert.deepEqual(events, [["attach-2", null, [file]]]);
});

test("Assistant offers typing when the policy or the device refuses the microphone", async () => {
  globalThis.SpeechRecognition = class { start() { assert.fail("started after refusal"); } };
  navigator.mediaDevices = { getUserMedia: async () => { throw new Error("denied"); } };
  const elements = lines("question", "composer");
  const blocked = draw("assistant", elements, false);
  assert.ok(blocked.root.find((it) => it.textContent === "Dictation is unavailable here. You can type your question."));
  assert.ok(!blocked.root.find((it) => it.textContent === "Dictate"));
  const { root, tools, events } = draw("assistant", elements);
  root.find((node) => node.textContent === "Dictate").emit("click");
  tools.sheet.find((node) => node.textContent === "Use microphone").emit("click");
  await tick();
  assert.ok(root.find((it) => it.textContent === "The microphone is unavailable. You can type your question."));
  assert.equal(root.find((it) => it.tag === "textarea").value, "draft");
  assert.deepEqual(events, []);
});

test("a new conversation ends a pending microphone request even when the field stays", async () => {
  let grant;
  const calls = [];
  globalThis.SpeechRecognition = class { start() { calls.push("start"); } };
  navigator.mediaDevices = { getUserMedia: () => new Promise((resolve) => { grant = resolve; }) };
  const { root, tools } = draw("assistant", [
    ...lines("question", "composer"), element("new-chat", "button", button("New chat")),
  ]);
  root.find((node) => node.textContent === "Dictate").emit("click");
  tools.sheet.find((node) => node.textContent === "Use microphone").emit("click");
  await tick();
  root.find((node) => node.dataset.id === "new-chat").emit("click");
  grant({ getTracks: () => [{ stop: () => calls.push("released") }] });
  await tick();
  assert.deepEqual(calls, ["released"]);
});

test("pasted files go through Home's count and size checks before any upload", async () => {
  const { root, tools, events } = draw("chat-room", [
    ...lines("text", "write"),
    element("attach-3", "file_button", { enabled: true, pick: "many_files" }),
  ]);
  const link = {
    upload: async (what) => { events.push(what); return { file: "grant" }; },
    part: async (file, from, part) => events.push([file, from, part.byteLength]),
    give: async (what) => events.push(what),
  };
  let sent;
  tools.bring = (id, row, files) => {
    sent = bringFiles(link, { window: 2, seen: 7, id, row, files, layers: tools.layers, tell: tools.tell });
  };
  const input = root.find((it) => it.tag === "textarea");
  const file = new File(["abc"], "ok.txt", { type: "text/plain" });
  for (const files of [Array(101).fill(file), [file, { name: "big", size: 100 * 1024 * 1024 + 1 }], [file]]) {
    input.emit("paste", { clipboardData: { files } });
    await sent;
  }
  assert.deepEqual(events, [
    "At most 100 files at once.", "“big” is larger than 100 MB.",
    { window: 2, id: "attach-3", name: "ok.txt", media_type: "text/plain", size: 3 },
    ["grant", 0, 3], { window: 2, seen: 7, id: "attach-3", row: null, uploads: ["grant"] },
  ]);
});

test("Stop of an upload works until the app gets the files, and not a moment longer", async () => {
  const { tools } = draw("chat-room", []);
  for (const at of ["part", "give"]) for (const way of ["press", "Escape", "the window ends"]) {
    const did = [];
    let sheet, ends, arrive;
    const step = (name) => () => { did.push(name); return name === at ? new Promise((resolve) => { arrive = resolve; }) : { file: "grant" }; };
    const link = { upload: step("upload"), part: step("part"), give: step("give"), dropUpload: () => did.push("drop") };
    const layers = {
      ends: (end) => { ends = end; return () => {}; },
      open: (box) => { sheet = box; }, close: () => did.push("gone"),
    };
    const sent = bringFiles(link, { window: 2, seen: 7, id: "attach-3", files: [new File(["abc"], "ok.txt")], layers, tell: tools.tell });
    while (!sheet) await new Promise((resolve) => setTimeout(resolve, 20));
    const stop = sheet.find((node) => node.textContent === "Stop");
    assert.equal(stop.disabled === true, at === "give", at);
    // A browser sends no press to a button that is off.
    if (way === "press") { if (!stop.disabled) stop.emit("click"); }
    else if (way === "Escape") assert.equal(sheet.emit("cancel"), false);
    else ends();
    const goes = at === "part" || way === "the window ends";
    assert.equal(did.includes("gone"), goes, `${at}, ${way}`);
    arrive();
    await sent;
    assert.deepEqual(did, ["upload", "part", ...(at === "part" ? ["gone", "drop"] : ["give", "gone"])], `${at}, ${way}`);
  }
});

test("a different app cannot opt into device controls by reusing a name", () => {
  const { root, events } = draw("other", [
    ...lines("question", "composer"), ...lines("text", "write"),
    element("attach-1", "file_button", { enabled: true, pick: "many_files" }),
    element("split", "split", { side_label: "Left", main_label: "Right", main_shown: true }),
    element("side", "group", group("column"), { parent: "split" }),
    element("main", "group", group("column"), { parent: "split" }),
  ]);
  assert.ok(!root.find((node) => node.role === "separator" || node.textContent === "Dictate"));
  const input = root.find((node) => node.dataset.id === "text").find((node) => node.tag === "textarea");
  assert.ok(input.emit("paste", { clipboardData: { files: [new File(["x"], "x.txt")] } }));
  assert.deepEqual(events, []);
});

function question(value = "") {
  return element("question", "field", field("Your question", { kind: "lines", tells: "while_typing", value }), { parent: "composer" });
}

test("a phone keyboard confirming a word with 229 does not submit an Assistant question", () => {
  const { root, events } = draw("assistant", [lines("question", "composer")[0], question()], false);
  const input = root.find(node => node.tag === "textarea");
  root.find(node => node.dataset.id === "question").closest = () => root.children[0];
  input.value = "まだ";
  assert.equal(input.emit("keydown", { key: "Enter", keyCode: 229 }), true);
  assert.deepEqual(events, []);
  input.emit("keydown", { key: "Enter", keyCode: 13 });
  assert.equal(events.at(-1).form_sent[0], "composer");
});

test("putting Chat away sends the last letters before the phone can freeze the page", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const text = element("text", "field", field("Message", { kind: "lines", tells: "while_typing" }), { parent: "write" });
  const { root, events, tools, painter } = draw("chat-room", [lines("text", "write")[0], text]);
  const input = root.find(node => node.tag === "textarea");
  input.value = "last few letters";
  input.emit("input");
  assert.deepEqual(events, []);
  tools.seen = () => ({ visible: false, front: false });
  painter.seen();
  assert.deepEqual(events, [{ typed: ["text", input.value] }]);
  t.mock.timers.tick(250);
  assert.equal(events.length, 1);
});

test("late People words keep the pending switch and the next press reverses it", async t => {
  const language = elastosWords.language();
  t.after(() => elastosWords.set(language));
  const view = globalThis.window;
  t.after(() => { globalThis.window = view; });
  globalThis.window = {};
  const events = new EventTarget();
  const pending = [];
  const { root, painter } = draw("people", [], true, {
    did: what => new Promise((resolve, reject) => pending.push({ what, resolve, reject })),
  });
  const show = keptWords("people", events, undefined, painter.apply);
  const toggle = on => element("public.on", "toggle", { label: "Let people find me", enabled: true, on });
  show({ order: ["public.on"], elements: [toggle(true)] });
  const control = root.find(node => node.role === "switch");
  control.emit("click");
  elastosWords.add((await import("../capsules/home/browser/answers.js")).default);
  elastosWords.set("de");
  events.dispatchEvent(new Event("elastos:language"));
  assert.equal(control.children[0].textContent, "Andere dürfen mich finden");
  assert.equal(control["aria-checked"], "false");
  control.emit("click");
  assert.deepEqual(pending.map(it => it.what.toggled), [["public.on", false], ["public.on", true]]);
  pending[0].resolve();
  pending[1].reject();
  await tick();
  assert.equal(control["aria-checked"], "false");
  show({ elements: [toggle(true)] });
  assert.equal(control["aria-checked"], "true");
});

test("late words translate labels and keep pending tabs, panes, slider and choices", async t => {
  const language = elastosWords.language();
  const view = globalThis.window;
  t.after(() => { elastosWords.set(language); globalThis.window = view; });
  globalThis.window = {};
  const events = new EventTarget();
  const pending = [];
  const { root, painter, tools } = draw("people", [], true, {
    did: () => new Promise((_, reject) => pending.push(reject)),
  });
  const show = keptWords("people", events, undefined, painter.apply);
  const label = "Let people find me";
  const options = [{ key: "a", label: "A" }, { key: "b", label }];
  const elements = [
    element("where", "tabs", { label, chosen: "a" }),
    ...options.map(({ key, label }) => element(key, "page", { label }, { parent: "where" })),
    element("panes", "split", { side_label: label, main_label: label, main_shown: true }),
    element("level", "slider", { label, enabled: true, least: 0, most: 10, step: 0.5, value: 3 }),
    ...["menu", "buttons"].map(look => element(look, "choice", { label, enabled: true, look, options, chosen: ["a"] })),
  ];
  show({ order: elements.map(item => item.id), elements });
  const tab = root.find(node => node.dataset.page === "b");
  const back = root.find(node => node.className === "s-button s-back");
  const slider = root.find(node => node.type === "range");
  const output = root.find(node => node.tag === "output");
  const menu = root.find(node => node.role === "combobox");
  const buttons = root.find(node => node.tag === "fieldset");
  tab.onclick();
  back.emit("click");
  slider.value = "7.5";
  slider.emit("input");
  slider.emit("change");
  assert.equal(output.textContent, "7.5");
  menu.emit("click");
  tools.sheet.find(node => node.role === "listbox").children[1].emit("click");
  const [a, b] = buttons.querySelectorAll("input");
  a.checked = false;
  b.checked = true;
  b.emit("change");
  assert.equal(pending.length, 5);
  root.scrollTop = 240;
  elastosWords.add((await import("../capsules/home/browser/answers.js")).default);
  elastosWords.set("de");
  events.dispatchEvent(new Event("elastos:language"));
  const translated = "Andere dürfen mich finden";
  const state = () => ({
    tab: tab["aria-selected"], back: back.hidden, slider: slider.value, menu: menu.children[0],
    buttons: buttons.querySelectorAll("input").filter(input => input.checked).map(input => input.value),
  });
  assert.deepEqual(state(), { tab: "true", back: true, slider: "7.5", menu: translated, buttons: ["b"] });
  assert.equal(output.textContent, "7,5");
  assert.equal(root.scrollTop, 240);
  assert.equal(tab.children[0], translated);
  const selected = buttons.find(node => node.tag === "label" && node.children[0].checked);
  assert.equal(selected.children[1].children[0], translated);
  for (const reject of pending) reject();
  await tick();
  assert.deepEqual(state(), { tab: "false", back: false, slider: "3", menu: "A", buttons: ["a"] });
  assert.equal(output.textContent, "3");
});

test("late words keep a pending row selection until Home refuses it", async t => {
  rowFrames(t);
  const language = elastosWords.language();
  const previous = globalThis.window;
  t.after(() => { elastosWords.set(language); globalThis.window = previous; });
  globalThis.window = {};
  const events = new EventTarget();
  const pending = Promise.withResolvers();
  const { root, painter } = draw("people", [], true, {
    did: what => {
      assert.deepEqual(what, { rows_chosen: ["people", ["b"]] });
      return pending.promise;
    },
  });
  t.after(painter.clear);
  document.createTextNode = text => text;
  const show = keptWords("people", events, undefined, painter.apply);
  const list = element("people", "rows", rowsOf("Let people find me", "list", 2, { chosen: ["a"] }));
  const rows = ["a", "b"].map((key, at) => [at, rowOf(key, [key])]);
  show({ order: ["people"], elements: [list], rows: { people: { version: 1, rows } } });
  const view = root.find(node => node.role === "listbox");
  Object.assign(view, { clientWidth: 300, clientHeight: 250, scrollTop: 0 });
  const selected = () => view.find(node => node["aria-selected"] === "true").dataset.key;
  assert.equal(selected(), "a");
  view.emit("keydown", { key: "ArrowDown" });
  assert.equal(selected(), "b");
  elastosWords.add((await import("../capsules/home/browser/answers.js")).default);
  elastosWords.set("de");
  events.dispatchEvent(new Event("elastos:language"));
  assert.equal(view["aria-label"], "Andere dürfen mich finden");
  assert.equal(selected(), "b");
  pending.reject();
  await tick();
  assert.equal(selected(), "a");
});

// Serve only the named module from memory. A failed address stays failed.
function lateModule(t, path, source) {
  const asked = [];
  const hooks = registerHooks({ resolve(name, context, next) {
    if (name.split("?")[0] !== path) return next(name, context);
    asked.push(name);
    if (!name.includes("try=")) throw new Error("503");
    return { shortCircuit: true, url: "data:text/javascript," + encodeURIComponent(source) };
  } });
  t.after(() => hooks.deregister());
  return asked;
}

test("People tries Send and Scan again on the next visit in the same window", async t => {
  const view = globalThis.window;
  t.after(() => { globalThis.window = view; });
  globalThis.window = { matchMedia: () => ({ matches: true }) };
  const warning = t.mock.method(console, "warn", () => {});
  const asked = lateModule(t, "/apps/home/home-invite.js", `
    export const sender = () => ({ label: "Send invite" });
    export const scansInto = (node, input) => { input.scan = true; };
  `);
  const controls = [element("invite.copy", "button", button("Copy the invite", { copies: "invite" })),
    element("add.id", "field", field("Their invite or their ID"))];
  const { root, painter } = draw("people", controls);
  await tick();
  assert.ok(root.find(node => node.textContent === "Copy the invite"));
  assert.equal(warning.mock.callCount(), 1);
  assert.equal(asked.length, 1);
  painter.apply({ order: [], elements: [] });
  painter.apply({ order: controls.map(it => it.id), elements: controls });
  await tick();
  assert.equal(asked.length, 2);
  assert.notEqual(asked[0], asked[1]);
  assert.ok(root.find(node => node.textContent === "Send invite"));
  assert.ok(root.find(node => node.tag === "input").scan);
});

test("Browser tries a fresh display address after a failed import and a successful probe", async t => {
  const asked = lateModule(t, "./service-display.js", `
    export function attachServiceDisplay({ host }) { host.ready = true; return {}; }
  `);
  const probe = t.mock.method(globalThis, "fetch", async () => ({ ok: true }));
  const { root } = draw("browser", [element("picture", "surface", { label: "One", shows: "browser:one" })]);
  await tick();
  assert.equal(probe.mock.calls[0].arguments[0].pathname.endsWith("/service-display.js"), true);
  assert.ok(asked.includes("./service-display.js"));
  assert.ok(asked.includes("./service-display.js?try=1"));
  assert.ok(root.find(node => node.ready));
  assert.equal(root.find(node => node.className === "service-display-again"), undefined);
});

test("late Browser words relabel the address without replacing an unfocused edit", () => {
  const address = label => element("address", "field",
    field(label, { kind: "web_address", value: "old.example" }), { parent: "bar" });
  const { root, painter, events } = draw("browser", [
    element("bar", "group", group("toolbar")), address("Address"),
  ]);
  const input = root.find(node => node.tag === "input");
  input.focus();
  input.value = "draft.example";
  input.emit("input");
  document.activeElement = null;
  input.emit("blur");
  painter.apply({ elements: [address("Adresse")] }, true);
  assert.equal(root.find(node => node.tag === "label").textContent, "Adresse");
  assert.equal(input.placeholder, "Adresse");
  assert.equal(input.value, "draft.example");
  assert.deepEqual(events, [{ typed: ["address", "draft.example"] }]);
});

test("what draws a website comes with Browser alone, and can be asked for again", async t => {
  const language = elastosWords.language();
  t.after(() => elastosWords.set(language));
  const website = (label, shows = "browser:one") => element("picture", "surface", { label, shows });
  const shown = [];
  const drawing = { attachServiceDisplay({ host, label }) {
    const display = { host, label, focus() { this.focused = true; }, name(text) { this.label = text; }, detach() { this.gone = true; } };
    shown.push(display);
    return display;
  } };
  const asked = [];
  const bringDisplay = () => new Promise((resolve, reject) => asked.push({ resolve, reject }));
  draw("library", [], true, { bringDisplay });
  assert.equal(asked.length, 0, "Library asked for it");
  const { root, painter } = draw("browser", [website("One")], true, { bringDisplay });
  asked.shift().reject(new Error("Home was away while Browser opened"));
  const find = (name) => root.find((node) => node.className === `service-display-${name}`);
  assert.equal(find("note").textContent, "Connecting…");
  elastosWords.set("de");
  painter.apply({ elements: [website("Eins")] }, true);
  assert.equal(find("note").textContent, "Verbindung wird aufgebaut …");
  asked.shift().reject(new Error("Home is away"));
  await tick();
  assert.equal(find("note").textContent, "Das Bild kam nicht zurück.");
  const retry = find("again");
  assert.equal(retry.textContent, "Noch einmal versuchen");
  elastosWords.set("en");
  painter.apply({ elements: [website("One")] }, true);
  assert.equal(find("note").textContent, "The picture did not come back.");
  assert.equal(find("again"), retry);
  assert.equal(retry.textContent, "Try again");
  // The person presses, and is there while it comes. The page has another name by then.
  find("again").focus();
  find("again").emit("click");
  assert.equal(find("again"), undefined);
  painter.apply({ elements: [website("Two")] });
  asked.shift().resolve(drawing);
  await tick();
  assert.deepEqual(shown.map(({ label, focused }) => [label, focused]), [["Two", true]]);
  // Another page takes the place while the first one still comes. Only the last one stands there.
  painter.apply({ elements: [website("Three", "browser:three")] });
  painter.apply({ elements: [website("Four", "browser:four")] });
  asked.splice(0).forEach(({ resolve }) => resolve(drawing));
  await tick();
  assert.deepEqual(shown.map(({ label, gone }) => [label, gone]), [["Two", true], ["Four", undefined]]);
  assert.equal(shown[1].focused, undefined, "it took the keyboard from where the person is");
});

test("a removed search field cannot report into a new screen with the same name", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const search = element("search", "field", field("Search", { kind: "search", tells: "while_typing" }));
  const { root, painter, events } = draw("library", [search]);
  const input = root.find(node => node.tag === "input");
  input.value = "old folder";
  input.emit("input");
  painter.apply({ order: [], elements: [] });
  painter.apply({ order: ["search"], elements: [search] });
  t.mock.timers.tick(250);
  assert.deepEqual(events, []);
});

test("an earlier reply while the next edit is in flight leaves the new words intact", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { root, painter, tools } = draw("assistant", [lines("question", "composer")[0], question()], false);
  const input = root.find(node => node.tag === "textarea");
  const replies = [];
  tools.did = () => new Promise(resolve => replies.push(resolve));
  const show = value => painter.apply({ elements: [question(value)] });
  input.focus();
  for (const words of ["one", "one two"]) {
    input.value = words;
    input.emit("input");
    t.mock.timers.tick(250);
  }
  replies[0]();
  await tick();
  show("one");
  assert.equal(input.value, "one two");
  replies[1]();
  await tick();
  show("one");
  assert.equal(input.value, "one two", "a delayed view can arrive after the receipt");
  show("one two");
  show("");
  assert.equal(input.value, "", "a clear after delivery still works");
});

test("one press of Command and Enter sends a question once", () => {
  const { root, events } = draw("assistant", [lines("question", "composer")[0], question()], false);
  const [form] = root.children;
  const input = root.find(node => node.tag === "textarea");
  root.find(node => node.dataset.id === "question").closest = () => form;
  input.value = "How far is the moon?";
  const press = () => Object.assign(new Event("keydown", { cancelable: true }),
    { key: "Enter", keyCode: 13, metaKey: true, ctrlKey: true });
  const sent = () => events.filter(event => event.form_sent).length;
  // In a page the press goes on from the field to the form around it.
  const one = press();
  input.dispatchEvent(one);
  form.dispatchEvent(one);
  assert.equal(sent(), 1);
  form.dispatchEvent(press());
  assert.equal(sent(), 2, "a control that does nothing with it leaves it to the form");
});

test("a window says what is not saved when Home refused the last words", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { root, painter, tools } = draw("assistant", [lines("question", "composer")[0], question()], false);
  const input = root.find(node => node.tag === "textarea");
  const reply = Promise.withResolvers();
  tools.did = () => reply.promise;
  input.value = "one";
  input.emit("input");
  t.mock.timers.tick(250);
  const closing = painter.settled();
  reply.reject(new Refused("denied", "This is switched off now"));
  assert.deepEqual(await closing, ["Your question"]);
  painter.apply({ elements: [question("one")] });
  tools.did = async () => ({});
  assert.deepEqual(await painter.settled(), [], "the app has them");
});

test("closing waits for the last words, and an older view does not count for them", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { root, painter, tools } = draw("assistant", [lines("question", "composer")[0], question("hello")], false);
  const input = root.find(node => node.tag === "textarea");
  const replies = [];
  tools.did = () => new Promise((resolve, reject) => replies.push({ resolve, reject }));
  const write = (words) => {
    input.value = words;
    input.emit("input");
    t.mock.timers.tick(250);
  };
  write("hello!");
  const closing = painter.settled();
  // The first words again, while the page still shows the view from before.
  write("hello");
  replies[0].resolve();
  await tick();
  replies[1].reject(new Refused("denied", "This is switched off now"));
  assert.deepEqual(await closing, ["Your question"], "Home still has the words before");
  const again = painter.settled();
  await tick();
  replies[2].resolve();
  assert.deepEqual(await again, []);
  const last = painter.settled();
  input.value = "hello you";
  input.emit("input");
  assert.deepEqual(await last, ["Your question"], "nobody has told Home of these yet");
});

test("a delayed reply after the field is left keeps the latest words", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { root, painter, tools } = draw("assistant", [lines("question", "composer")[0], question()], false);
  const input = root.find(node => node.tag === "textarea");
  const sent = [];
  const replies = [];
  tools.did = (what) => {
    sent.push(what);
    return new Promise((resolve, reject) => replies.push({ resolve, reject }));
  };
  const show = value => painter.apply({ elements: [question(value)] });
  input.focus();
  input.value = "one";
  input.emit("input");
  t.mock.timers.tick(250);
  input.value = "one two";
  input.emit("input");
  input.emit("blur");
  document.activeElement = null;
  replies[0].resolve();
  await tick();
  show("one");
  replies[1].reject(Object.assign(new Error("lost"), { status: 0 }));
  await tick();
  show("one");
  assert.equal(input.value, "one two");
  const saving = painter.settled();
  assert.deepEqual(sent.at(-1), { typed: ["question", "one two"] });
  replies[2].resolve();
  assert.deepEqual(await saving, []);
  show("one two");
  show("");
  assert.equal(input.value, "", "a clear after delivery still works");
});

function chatDraft(t, form = "write") {
  rowFrames(t);
  const chats = name => element("chats", "rows", rowsOf("Chats", "list", 0, { chosen: [name] }));
  const text = value => element("text", "field", field("Message", {
    kind: "lines", tells: "while_typing", value,
  }), { parent: form });
  const { root, painter, tools, events } = draw("chat-room", [chats("ann"), lines("text", form)[0], text("")]);
  t.after(painter.clear);
  const input = root.find(node => node.tag === "textarea");
  return { chats, text, painter, tools, events, input };
}

test("after a lost typing reply Chat shows the uncertain send and the later draft together", async t => {
  const { text, painter, tools, events, input } = chatDraft(t, "write-7");
  const deliver = tools.did;
  tools.did = async () => { throw new Error("lost reply"); };
  input.value = "private note";
  input.emit("input");
  t.mock.timers.tick(250);
  await tick();
  tools.did = deliver;
  painter.apply({ elements: [text("one\nnot a private note")] });
  assert.equal(input.value, "private note", "part of a line is not the draft");
  painter.apply({ elements: [text("one\nprivate note")] });
  assert.equal(input.value, "one\nprivate note");
  assert.deepEqual(await painter.settled(), []);
  assert.deepEqual(events, [], "no new edit replaces Chat's retry");
  painter.apply({ elements: [text("private note")] });
  assert.equal(input.value, "private note", "only the first message went out");
});

for (const lost of [true, false]) test(`Chat corrects a typo before the typing reply ${lost ? "is lost" : "arrives"}`, async (t) => {
  const { chats, painter, tools, events, input } = chatDraft(t);
  const reply = Promise.withResolvers();
  tools.did = what => {
    events.push(what);
    return reply.promise;
  };
  input.value = "a";
  input.emit("input");
  t.mock.timers.tick(250);
  assert.deepEqual(events, [{ typed: ["text", "a"] }]);
  for (const value of ["ab", "a"]) {
    input.value = value;
    input.emit("input");
  }
  t.mock.timers.tick(250);
  if (lost) reply.reject(new Error("reply lost"));
  else reply.resolve();
  await tick();
  painter.apply({ elements: [chats("bob")] });
  assert.equal(input.value, "");
  assert.deepEqual(await painter.settled(), lost ? ["Message"] : []);
  assert.equal(events.length, 1);
  painter.apply({ elements: [chats("ann")] });
  assert.equal(input.value, lost ? "a" : "");
});

test("an unanswered Chat draft stays with its conversation when the text field is reused", async (t) => {
  const { chats, text, painter, tools, events, input } = chatDraft(t);
  const deliver = tools.did;
  tools.did = async () => { throw new Error("reply lost"); };
  input.value = "for Ann";
  input.emit("input");
  input.emit("blur");
  await tick();
  tools.did = deliver;
  painter.apply({ elements: [chats("bob"), text("Bob's draft")] });
  assert.equal(input.value, "Bob's draft");
  assert.deepEqual(await painter.settled(), ["Message"], "closing still warns about Ann's draft");
  assert.deepEqual(events, []);
  painter.apply({ elements: [text("")] });
  input.value = "for Bob";
  input.emit("input");
  // Both conversations have the same server value, so the field is omitted.
  painter.apply({ elements: [chats("cal")] });
  t.mock.timers.tick(250);
  assert.equal(input.value, "");
  assert.deepEqual(events, [], "Bob's timer cannot write into Cal's conversation");
  for (const name of ["Ann", "Bob"]) {
    painter.apply({ elements: [chats(name.toLowerCase()), text("")] });
    assert.equal(input.value, "for " + name);
    await painter.settled();
    assert.deepEqual(events.at(-1), { typed: ["text", "for " + name] });
  }
  assert.deepEqual(await painter.settled(), []);
  assert.equal(events.length, 2);
});

async function mounted(t, app, elements, say) {
  rowFrames(t);
  const { root, over, page } = screenParts();
  const home = createHome();
  home.present(elements);
  let next;
  t.mock.method(globalThis, "fetch", async (url, { body }) => {
    if (!body) {
      if (url.includes("after=0")) return Response.json(home.view(0));
      return new Promise(resolve => { next = () => resolve(Response.json(home.view(1))); });
    }
    return Response.json(await Promise.all(JSON.parse(body).map(entry => say(home, entry))));
  });
  const screen = mountScreen({ app, run: "test" }, {
    token: "test", home: { ask() {} },
    areas: { box: new Part("div"), root, over, said: new Part("p") },
  });
  t.after(() => { screen.dispose(); globalThis.document = page; });
  screen.mount(new Part("div"));
  await tick();
  return { root, home, screen, show: () => next() };
}

async function chatWithLostReply(t, elements) {
  const edits = [];
  const page = await mounted(t, "chat-room", elements, (_, { did, repeat }) => {
    const { typed } = (did || repeat).what;
    if (typed) {
      edits.push(typed[1]);
      if (edits.length === 1) throw new Error("reply lost");
    }
    return { ok: {} };
  });
  return { ...page, edits };
}

for (const id of ["find", "search"]) test(`Chat closes when Home confirms ${id} after a lost typing reply`, async t => {
  const { root, home, edits, show, screen } = await chatWithLostReply(t, [
    element(id, "field", field("Search", { kind: "search", tells: "while_typing" })),
  ]);
  const input = root.find(node => node.tag === "input");
  input.value = "ann";
  input.emit("input");
  t.mock.timers.tick(250);
  await tick();
  home.change(id, { value: "ann" });
  show();
  await tick();
  assert.equal(await screen.close(), true);
  assert.deepEqual(edits, ["ann"]);
});

for (const arrived of [true, false]) test("a returning Home resends only a missing Chat edit"
  + (arrived ? " after a recovered send" : " after a lost edit"), async t => {
  const { root, home, edits, show, screen } = await chatWithLostReply(t, [
    element("chats", "rows", rowsOf("Chats", "list", 0, { chosen: ["direct:ann"] })),
    ...lines("text", "write-9"),
  ]);
  const input = root.find(node => node.tag === "textarea");
  input.value = "private note";
  input.emit("input");
  input.emit("blur");
  await tick();
  if (arrived) home.change("text", { value: "one\nprivate note" });
  else home.newer();
  show();
  await tick();
  assert.equal(input.value, arrived ? "one\nprivate note" : "private note");
  assert.deepEqual(edits, arrived ? ["private note"] : ["private note", "private note"]);
  assert.equal(await screen.close(), true);
});

test("a lost typing reply keeps newer words safe from delayed echoes", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { root, painter, tools, events } = draw("assistant", [lines("question", "composer")[0], question()], false);
  const input = root.find(node => node.tag === "textarea");
  const deliver = tools.did;
  tools.did = async what => {
    await deliver(what);
    if (what.typed[1] === "one") throw new Error("reply lost");
  };
  input.focus();
  for (const value of ["o", "one", "one two"]) {
    input.value = value;
    input.emit("input");
    t.mock.timers.tick(250);
    await tick();
  }
  assert.deepEqual(events.map(event => event.typed[1]), ["o", "one", "one two"]);
  for (const echo of ["o", "one"]) {
    painter.apply({ elements: [question(echo)] });
    assert.equal(input.value, "one two");
  }
  painter.apply({ elements: [question("one two")] });
  painter.apply({ elements: [question()] });
  assert.equal(input.value, "");
});

test("a phone opens an Inbox request at its start even when the pane title stays the same", () => {
  const panes = main_shown => element("panes", "split", { side_label: "Requests", main_label: "The open request", main_shown });
  const { root, painter, tools } = draw("inbox", [panes(false)]);
  tools.width = () => "compact";
  root.scrollTop = 430;
  painter.apply({ elements: [panes(true)] });
  assert.equal(root.scrollTop, 0);
  root.scrollTop = 200;
  painter.apply({ elements: [panes(true)] });
  assert.equal(root.scrollTop, 200);
  root.find(node => node.className === "s-button s-back").emit("click");
  assert.equal(root.scrollTop, 0);
});

for (const draft of ["", "old"]) test(`the app can clear a submitted field before the typing receipt comes back (draft "${draft}")`, (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { root, tools, painter, events } = draw("assistant", [lines("question", "composer")[0], question(draft)], false);
  const input = root.find(node => node.tag === "textarea");
  input.focus();
  if (draft) {
    input.value = "";
    input.emit("input");
    t.mock.timers.tick(250);
    assert.deepEqual(events, [{ typed: ["question", ""] }]);
  }
  tools.did = () => new Promise(() => {});
  input.value = "Answer this";
  input.emit("input");
  root.children[0].emit("submit");
  painter.apply({ elements: [question()] });
  assert.equal(input.value, "");
});

function rowFrames(t) {
  t.mock.timers.enable({ apis: ["setTimeout", "setInterval"] });
  const frames = [];
  globalThis.requestAnimationFrame = run => frames.push(run);
  globalThis.matchMedia = () => ({ matches: true });
  globalThis.ResizeObserver = class { observe() {} disconnect() {} };
  globalThis.DOMRect = class {};
  t.after(() => {
    delete globalThis.requestAnimationFrame;
    delete globalThis.matchMedia;
    delete globalThis.ResizeObserver;
    delete globalThis.DOMRect;
  });
  return () => frames.splice(0).forEach(run => run());
}

function phoneRows(t, rows, options = {}, status = 200) {
  const paint = rowFrames(t);
  draw("library", []);
  document.createTextNode = text => text;
  const requests = [];
  const tools = {
    hand: createHand(), width: () => "compact", dropZone() {}, takes() {}, tell() {},
    did: async what => {
      requests.push(what);
      if (status !== 200) throw Object.assign(new Error("request failed"), { status });
    },
    menuItems: () => [], openMenu(menu) { tools.menu = menu; },
    late: 0, wait: createWait(() => { tools.late += 1; }),
  };
  const list = createRows(tools);
  const view = list.root.children[1];
  Object.assign(view, { clientWidth: 286, clientHeight: 250, scrollTop: 0 });
  const set = (version, items) => list.set({ id: "files" }, rowsOf("Items", "table", items.length, {
    drags: true, menu: "item-menu", choose: "many", version,
    columns: [{ width: "wide", label: "Name" }, { width: "narrow", label: "Size", on_phone: true }],
    ...options,
  }), items.flatMap((row, i) => row ? [[i, row]] : []));
  set(1, rows);
  const at = key => view.find(node => node.dataset?.key === key);
  t.after(list.gone);
  return { list, view, tools, at, set, paint, requests };
}

const fileRow = (name, more) => rowOf(name, [name, "4 KB"], more);
const greyRow = name => fileRow(name, { enabled: false });
const clickOn = (on, node, event) => {
  node.dataset.place ??= node["data-place"];
  on.closest = () => node;
  on.emit("click", { pointerType: "mouse", ...event });
};

function screenParts() {
  const page = globalThis.document;
  globalThis.document = Object.assign(new EventTarget(), {
    createElement: tag => new Part(tag), createTextNode: text => text,
  });
  const root = new Part("main");
  const over = new Part("aside");
  over.prepend = node => over.insertBefore(node, over.children[0]);
  over.append = node => over.insertBefore(node, null);
  over.querySelector = selector => over.find(node => `.${node.className}` === selector);
  root.querySelectorAll = over.querySelectorAll = () => [];
  return { root, over, page };
}

async function mountedRows(t, status, { wait, news } = {}) {
  const paint = rowFrames(t);
  const { root, over, page } = screenParts();
  const home = createHome();
  home.present([element("files", "rows", rowsOf("Items", "list", 1))]);
  const requests = [];
  let reply;
  t.mock.method(globalThis, "fetch", async (url, { body, headers }) => {
    if (!body) {
      if (url.includes("after=0")) return Response.json(home.view(0));
      return new Promise(resolve => { reply = resolve; });
    }
    for (const { did } of JSON.parse(body)) {
      if (did.what.rows_wanted) requests.push([headers["x-elastos-home-token"], did.what.rows_wanted]);
    }
    if (status !== 200 && headers["x-elastos-home-token"] === "old") {
      if (wait) await wait;
      return new Response(null, { status });
    }
    home.put("files", [[0, fileRow("arrived")]]);
    return Response.json([{ ok: {} }]);
  });
  const screen = mountScreen({ app: "library", run: "test" }, {
    token: "old", news, home: { ask() {}, renew: async () => "new" },
    areas: { box: new Part("div"), root, over, said: new Part("p") },
  });
  t.after(() => { screen.dispose(); globalThis.document = page; });
  screen.mount(new Part("div"));
  async function advance(ms = 0) {
    await tick();
    t.mock.timers.tick(ms);
    await tick();
    paint();
    await tick();
  }
  await advance();
  assert.deepEqual(requests, [["old", ["files", 1, 0, 1]]]);
  function view(code) {
    if (code === 200) status = 200;
    reply(code === 200 ? Response.json(home.view(1)) : new Response(null, { status: code }));
  }
  return { screen, requests, root, over, advance, view };
}

for (const status of [401, 403]) test(`a mounted list resumes on silent token renewal after HTTP ${status}`, async t => {
  const { screen, requests, root, advance, view } = await mountedRows(t, status);
  screen.update({ token: "old" });
  await advance(5000);
  assert.equal(requests.length, 1);
  if (status === 401) view(401);
  else screen.update({ token: "new" });
  await advance();
  assert.ok(!root.inert);
  assert.deepEqual(requests.slice(1), [["new", ["files", 1, 0, 1]]]);
  view(200);
  await advance();
  assert.ok(root.find(node => node.dataset?.key === "arrived"));
});

for (const status of [401, 403]) test(`a late HTTP ${status} from the old token cannot stop renewed rows`, async t => {
  const { promise, resolve } = Promise.withResolvers();
  const { screen, requests, root, advance, view } = await mountedRows(t, status, { wait: promise });
  if (status === 401) view(401);
  else screen.update({ token: "new" });
  await advance();
  assert.equal(requests.length, 1);
  resolve();
  await advance();
  assert.deepEqual(requests.slice(1), [["new", ["files", 1, 0, 1]]]);
  view(200);
  await advance();
  assert.ok(root.find(node => node.dataset?.key === "arrived"));
});

for (const desk of [false, true])
for (const seconds of [10, 20]) test(`a mounted list resumes when Home returns ${seconds}s after Try now${desk ? " with shared news" : ""}`, async t => {
  let newer = [0];
  const news = desk ? createNews({ ask: async () => newer }) : null;
  const { requests, root, over, advance, view } = await mountedRows(t, 503, { news });
  for (const delay of [500, 1000, 0]) {
    view(503);
    await advance(delay);
  }
  assert.equal(root.inert, true);
  over.find(node => node.textContent === "Try now").emit("click");
  newer = []; // Home comes back with the same revision.
  await advance();
  assert.equal(root.inert, false);
  for (let elapsed = 0; elapsed < seconds; elapsed += 5) await advance(5000);
  assert.equal(requests.length, 4);
  view(200);
  await advance();
  if (seconds === 10) {
    assert.equal(requests.length, 4, "the last five-second delay still applies");
    await advance(5000);
  }
  assert.deepEqual(requests.slice(4), [requests[0]]);
  newer = [0]; // The rows have arrived.
  await advance(150);
  if (desk) await advance(1000); // Shared news waits a second after an empty reply.
  view(200);
  await advance();
  assert.ok(root.find(node => node.dataset?.key === "arrived"));
});

test("Library Move takes the file whose More button was tapped", (t) => {
  const { at, tools } = phoneRows(t, ["a", "b", "c"].map(fileRow), { chosen: ["a", "c"] });
  const more = at("b").find(node => node.title === "More");
  more.emit("click");
  tools.menu.chosen(tools.menu.items.find(item => item.move));
  assert.deepEqual(tools.hand.keys, ["b"]);
  at("c").find(node => node.title === "More").emit("click");
  tools.menu.chosen(tools.menu.items.find(item => item.move));
  assert.deepEqual(tools.hand.keys, ["a", "c"]);
});

for (const trigger of ["timer", "contextmenu"]) test(`a refreshed row cannot take a held touch (${trigger})`, (t) => {
  const { view, tools, set, at } = phoneRows(t, [fileRow("a")]);
  view.closest = () => at("a");
  at("a").dataset.place = "0";
  view.emit("pointerdown", { pointerType: "touch", pointerId: 1, clientX: 30, clientY: 20 });
  set(2, [fileRow("b")]);
  if (trigger === "contextmenu") {
    view.closest = () => at("b");
    at("b").dataset.place = "0";
    view.emit("contextmenu", { pointerType: "touch" });
  }
  t.mock.timers.tick(500);
  assert.equal(tools.menu?.label, undefined);
  view.emit("pointerup", { pointerId: 1 });
  view.closest = () => at("b");
  at("b").dataset.place = "0";
  view.emit("pointerdown", { pointerType: "touch", pointerId: 2, clientX: 30, clientY: 20 });
  set(3, [fileRow("b")]); // The same row can arrive again during the hold.
  t.mock.timers.tick(500);
  assert.equal(tools.menu.label, "b");
});

test("a stationary list asks again for missing rows and stops once they arrive", (t) => {
  const { requests, paint, list } = phoneRows(t, [null]);
  paint();
  assert.deepEqual(requests, [{ rows_wanted: ["files", 1, 0, 1] }]);
  t.mock.timers.tick(5000);
  paint();
  assert.equal(requests.length, 2);
  list.bring(1, [[0, fileRow("a")]]);
  t.mock.timers.tick(5000);
  paint();
  assert.equal(requests.length, 2);
});

test("recovery preserves the delay and limit of a page still retrying", async t => {
  const { list, requests, paint } = phoneRows(t, [null], {}, 503);
  await tick();
  list.retryRows();
  paint();
  assert.equal(requests.length, 1);
  for (let i = 0; i < 4; i++) {
    t.mock.timers.tick(5000);
    paint();
    await tick();
  }
  assert.equal(requests.length, 3);
});

for (const status of [200, 503, 401, 403, 410]) test(`missing rows have a request limit after HTTP ${status}`, async (t) => {
  const { view, requests, paint, set } = phoneRows(t, [null], {}, status);
  await tick();
  paint();
  assert.equal(requests.length, 1, "a repaint cannot bypass the delay");
  for (let i = 0; i < 5; i++) {
    t.mock.timers.tick(5000);
    paint();
    await tick();
  }
  if ([401, 403, 410].includes(status)) {
    assert.equal(requests.length, 1);
    return;
  }
  assert.equal(requests.length, 3);
  view.emit("scroll");
  paint();
  assert.equal(requests.length, 4);
  set(2, [null]);
  assert.deepEqual(requests[4], { rows_wanted: ["files", 2, 0, 1] });
});

test("a removed list stops asking for missing rows", (t) => {
  const { list, requests, paint } = phoneRows(t, [null]);
  paint();
  const frames = t.mock.method(globalThis, "requestAnimationFrame");
  list.gone();
  t.mock.timers.tick(5000);
  assert.equal(frames.mock.callCount(), 0, "the retry timer was cancelled");
  paint();
  assert.equal(requests.length, 1);
});

test("a window held at the stop or sign-in message waits for recovery to ask again", (t) => {
  const paint = rowFrames(t);
  const { painter, tools, events } = draw("library", [element("files", "rows", rowsOf("Items", "list", 1))]);
  t.after(painter.clear);
  const holds = [];
  tools.layers.hold = on => holds.push(on);
  paint();
  painter.hold(true);
  t.mock.timers.tick(5000);
  paint();
  assert.deepEqual(events, [{ rows_wanted: ["files", 1, 0, 1] }]);
  painter.hold(false);
  paint();
  assert.deepEqual(holds, [true, false]);
  assert.deepEqual(events[1], events[0]);
  assert.equal(events.length, 2);
});

test("a dialog above a list does not stop its missing rows from loading", (t) => {
  const { list, requests, paint } = phoneRows(t, [null]);
  paint();
  list.root.closest = selector => selector === "[inert]" ? list.root : null;
  t.mock.timers.tick(5000);
  paint();
  assert.equal(requests.length, 2);
});

test("Library leaves space for Size and More on a 320 px phone", (t) => {
  const { list, view } = phoneRows(t, [fileRow("a")]);
  const columns = list.root.style["--s-columns"];
  const minimum = [...columns.matchAll(/(\d+)px/g)].reduce((sum, [, px]) => sum + Number(px), 0);
  // Two 12 px gaps and 12 px padding at each end of the row.
  assert.ok(minimum + 48 <= view.clientWidth, columns);
  assert.match(columns, /44px$/);
});

function openedMenu(t, rows) {
  const page = phoneRows(t, rows);
  const { tools, at } = page;
  tools.closeMenu = () => { tools.menu?.closed(); tools.menu = null; };
  tools.pressItem = (_, press) => press();
  tools.menuItems = () => [{ id: "i-trash", label: "Delete", enabled: true }];
  at(rows[0].key).find(node => node.title === "More").emit("click");
  const { menu } = tools;
  // As the menu does: it closes, and then the item is chosen.
  const choose = (item) => { tools.closeMenu(); menu.chosen(menu.items.find(item)); };
  const pressed = () => page.requests.filter(what => what.row_pressed);
  return { ...page, menu, choose, pressed };
}
const move = item => item.move;
const remove = item => item.id === "i-trash";

test("a Library refresh cancels Move from a menu opened on the old row", (t) => {
  const { tools, choose, set } = openedMenu(t, [fileRow("old.txt")]);
  set(2, [null]);
  choose(move);
  assert.deepEqual(tools.hand.keys, [], "nothing is moved while nobody knows the new row");
  set(3, [fileRow("new.txt")]);
  assert.deepEqual(tools.hand.keys, []);
  assert.equal(tools.late, 1, "the person hears that it did not happen");
});

for (const [what, row] of [["another file", fileRow("new.txt")], ["another state of the file", rowOf("old.txt", ["old.txt", "9 KB"])]]) {
  test(`a menu closes when ${what} stands in the new list, and does nothing to it`, (t) => {
    const { tools, menu, set, pressed } = openedMenu(t, [fileRow("old.txt")]);
    set(2, [row]);
    assert.equal(tools.menu, null);
    for (const item of menu.items) menu.chosen(item);
    assert.deepEqual(tools.hand.keys, []);
    assert.deepEqual(pressed(), []);
  });
}

test("a menu stays open over a refresh that brings its row again", (t) => {
  const { list, tools, choose, set, pressed } = openedMenu(t, [fileRow("a.txt"), fileRow("b.txt")]);
  for (const version of [2, 3]) {
    set(version, [null, null]);
    assert.ok(tools.menu, "nobody knows yet");
    list.bring(version, [[1, fileRow("a.txt")]]);
    assert.ok(tools.menu, "the row is there again");
  }
  choose(remove);
  assert.deepEqual(pressed(), [{ row_pressed: ["files", "a.txt", "i-trash"] }]);
});

for (const there of [true, false]) {
  test(`an item that is chosen during a refresh is done ${there ? "once, to its row" : "to no other row"}`, (t) => {
    const { list, tools, choose, set, pressed } = openedMenu(t, [fileRow("a.txt"), fileRow("b.txt")]);
    set(2, [null, null]);
    choose(remove);
    list.bring(2, [[1, fileRow("b.txt")]]);
    assert.deepEqual(pressed(), [], "the place of the row is not known yet");
    list.bring(2, [[0, fileRow(there ? "a.txt" : "c.txt")]]);
    list.bring(2, [[0, fileRow(there ? "a.txt" : "c.txt")]]);
    assert.deepEqual(pressed(), there ? [{ row_pressed: ["files", "a.txt", "i-trash"] }] : []);
    assert.equal(tools.late, there ? 0 : 1, "what was lost is said once");
  });
}

// What ends a press that waits for its row. It is said once, and the press never comes later.
const ends = {
  "its second is over": ({ t }) => t.mock.timers.tick(1_000),
  "the person scrolls": ({ view }) => { view.scrollTop = 30; view.emit("scroll"); },
  "the person scrolled, and the rows come before the page hears of it": ({ view }) => { view.scrollTop = 30; },
  "the person scrolled, and a button takes the focus before the page hears of it": ({ view }) => { view.scrollTop = 30; view.emit("blur"); },
  "another list comes": ({ set }) => set(3, [null, null]),
  "its row comes back switched off": ({ list }) => list.bring(2, [[0, greyRow("a.txt")]]),
  "the window closes": ({ list }) => list.gone(),
  "the list is put away": ({ list, view }) => { view.clientHeight = 0; list.arrives(); view.clientHeight = 250; },
  "Home is away": ({ list }) => { list.hold(true); list.hold(false); },
  "the same button is pressed twice": ({ tools, press }) => assert.equal(tools.wait.follow(press), true),
  "another row is pressed": ({ press, at, pressRow }) => { pressRow(at("b.txt")); press.last = "b.txt"; },
};
for (const from of ["a row", "the keyboard", "the menu of a row"])
for (const [what, end] of Object.entries(ends)) test(`a press that waits after ${from} is over when ${what}`, (t) => {
  const page = openedMenu(t, [fileRow("a.txt"), fileRow("b.txt")]);
  const { list, view, tools, set, requests, choose, pressed } = page;
  const pressRow = (node) => clickOn(view, node, { ctrlKey: true });
  tools.width = () => "wide";
  if (from !== "the menu of a row") tools.closeMenu();
  set(2, [null, null]);
  let went = 0;
  const press = () => { went += 1; };
  if (from === "the menu of a row") choose(remove);
  else {
    if (from === "a row") pressRow(page.at("a.txt"));
    else view.emit("keydown", { key: "Home" });
    assert.equal(tools.wait.follow(press), true, "it is about the row before it");
  }
  const before = requests.length;
  assert.equal(tools.late, 0);
  end({ ...page, t, press, pressRow });
  for (const version of [2, 3]) list.bring(version, [[0, fileRow("a.txt")], [1, fileRow("b.txt")]]);
  t.mock.timers.tick(20_000);
  assert.equal(tools.late, 1, "it is said, and once");
  assert.equal(went, 0);
  assert.deepEqual(pressed(), []);
  // The row itself may still be chosen, as it is the last one that the person asked for.
  const chosen = requests.slice(before).filter(what => what.rows_chosen).map(what => what.rows_chosen[1].join());
  assert.ok(chosen.length <= 1 && chosen.every(key => key === (press.last || "a.txt")), chosen.join(" "));
  assert.equal(tools.wait.follow(press), false, "and then the buttons are free");
});

test("a row that comes back switched off is said without a button too, and the next button waits for the reader", (t) => {
  const { list, view, tools, at, set, requests } = phoneRows(t, [fileRow("a.txt"), fileRow("b.txt")]);
  tools.width = () => "wide";
  clickOn(view, at("a.txt"));
  set(2, [null, null]);
  clickOn(view, at("b.txt"));
  const before = requests.length;
  list.bring(2, [[0, fileRow("a.txt")], [1, greyRow("b.txt")]]);
  assert.equal(tools.late, 1);
  assert.equal(tools.wait.follow(() => assert.fail("it would count for a.txt")), true);
  assert.equal(tools.late, 2, "it is said again");
  assert.deepEqual(requests.slice(before).filter(what => what.rows_chosen), []);
  t.mock.timers.tick(1_000);
  assert.equal(tools.wait.follow(() => {}), false, "and then the buttons are free");
});

const twice = (view, node) => { clickOn(view, node); clickOn(view, node, { detail: 2 }); view.emit("dblclick", {}); };
for (const [what, pressIt] of Object.entries({
  "a finger": ({ view, grey }) => clickOn(view, grey, { pointerType: "touch" }),
  "a mouse, twice": ({ view, grey, tools }) => { tools.width = () => "wide"; twice(view, grey); },
  "something in the hand": ({ view, grey, tools }) => {
    Object.assign(tools, { accepts: () => true, drop: () => { tools.late += 1; } });
    tools.hand.take("files", ["a.txt"], () => {});
    clickOn(view, grey);
  },
})) test(`a row that is switched off takes no press of ${what}, and no button is held up by it`, (t) => {
  const { view, tools, at, requests } = phoneRows(t, [fileRow("a.txt"), greyRow("b.txt")], { opens: true });
  const before = requests.length;
  pressIt({ view, tools, grey: at("b.txt") });
  assert.equal(tools.late, 0, "nothing has changed there");
  assert.equal(tools.wait.follow(() => {}), false);
  assert.deepEqual(requests.slice(before).filter(what => what.rows_chosen || what.row_opened), []);
});

test("a double press on a row that is switched off changes nothing for the row that waits", (t) => {
  const { list, view, tools, at, set, requests } = phoneRows(t, [fileRow("a.txt"), greyRow("b.txt")]);
  tools.width = () => "wide";
  set(2, [null, null]);
  clickOn(view, at("a.txt"));
  twice(view, at("b.txt"));
  let went = 0;
  tools.wait.follow(() => { went += 1; });
  list.bring(2, [[0, fileRow("a.txt")], [1, greyRow("b.txt")]]);
  const did = requests.filter(what => what.rows_chosen || what.row_opened);
  assert.deepEqual([did, went, tools.late], [[{ rows_chosen: ["files", ["a.txt"]] }], 1, 0]);
});

test("a slow list: whoever has read the sentence and presses again waits for the row again", (t) => {
  const { list, view, tools, at, set, requests } = phoneRows(t, [fileRow("a.txt"), fileRow("b.txt")]);
  tools.width = () => "wide";
  clickOn(view, at("a.txt"));
  set(2, [null, null]);
  clickOn(view, at("b.txt"));
  const went = [];
  const press = (what) => assert.equal(tools.wait.follow(() => went.push(what)), true, "it would count for a.txt");
  for (const [round, late] of [["first", 1], ["second", 2], ["third", 3]]) {
    press(round);
    assert.equal(tools.late, late - 1, "it waits, and nothing is refused at once");
    t.mock.timers.tick(1_000);
    assert.equal(tools.late, late);
    t.mock.timers.tick(1_000);
  }
  press("fourth");
  list.bring(2, [[0, fileRow("a.txt")], [1, fileRow("b.txt")]]);
  assert.deepEqual([went, tools.late, requests.filter(what => what.rows_chosen).at(-1)], [["fourth"], 3, { rows_chosen: ["files", ["b.txt"]] }]);
});

for (const [what, brought, seconds] of [
  ["its file is gone", [[0, fileRow("a.txt")], [1, fileRow("new.txt")]], 1],
  ["its file stands outside the part that came", [[0, fileRow("a.txt")], [1, fileRow("c.txt")], [2, fileRow("d.txt")]], 1],
  ["the app never brings its place", [[0, fileRow("a.txt")]], 16],
]) test(`a button runs as always again, ${seconds} s after a press on a row, when ${what}`, (t) => {
  const { list, view, tools, at, set, paint, requests } = phoneRows(t, [fileRow("a.txt"), fileRow("b.txt"), fileRow("c.txt")]);
  tools.width = () => "wide";
  set(2, [null, null, null]);
  clickOn(view, at("b.txt"));
  list.bring(2, brought);
  for (let second = 1; second <= seconds; second += 1) {
    t.mock.timers.tick(1_000);
    paint();
  }
  assert.equal(tools.late, 1, "it is said");
  assert.equal(tools.wait.follow(() => assert.fail("nothing waits any more")), false, "the app hears of it at once");
  assert.deepEqual(requests.filter(what => what.rows_chosen), [], "and no other row was chosen");
});

test("a button pressed just as the list gives up goes to no other row", (t) => {
  const { view, tools, at, set, paint } = phoneRows(t, [fileRow("a.txt"), fileRow("b.txt")]);
  tools.width = () => "wide";
  clickOn(view, at("a.txt"));
  set(2, [null, null]);
  for (let second = 0; second < 14; second += 1) { t.mock.timers.tick(1_000); paint(); }
  clickOn(view, at("b.txt"));
  const late = tools.late;
  for (let tenth = 0; tenth < 30 && tools.wait.of(view); tenth += 1) { t.mock.timers.tick(100); paint(); }
  assert.equal(tools.late, late + 1, "the person hears that the row was not chosen");
  assert.equal(tools.wait.follow(() => assert.fail("it would count for a.txt")), true);
  t.mock.timers.tick(1_000);
  assert.equal(tools.wait.follow(() => {}), false, "who has read it is free");
});

test("a third list without an answer ends the wait for a row", (t) => {
  const { view, tools, at, set } = phoneRows(t, [fileRow("a.txt"), fileRow("b.txt")]);
  tools.width = () => "wide";
  set(2, [null, null]);
  clickOn(view, at("b.txt"));
  set(3, [null, null]);
  assert.equal(tools.late, 0, "one more list may come");
  set(4, [null, null]);
  assert.equal(tools.late, 1);
  t.mock.timers.tick(1_000);
  assert.equal(tools.wait.follow(() => {}), false);
});

for (const [what, options, event, width, said] of [
  ["opens a file on a phone", {}, { pointerType: "touch" }, "compact", 1],
  ["opens a place in a list that chooses nothing", { choose: "none" }, {}, "wide", 1],
  ["does nothing in Chat", { look: "messages" }, {}, "wide", 0],
  ["does nothing in a list that opens nothing", { choose: "none", opens: false }, {}, "wide", 0],
]) test(`no button is held for a row that is not to be chosen: a press that ${what}`, (t) => {
  const { view, tools, at, set } = phoneRows(t, [fileRow("a.txt")], options);
  tools.width = () => width;
  set(2, [null]);
  clickOn(view, at("a.txt"), event);
  t.mock.timers.tick(said * 2_000);
  assert.equal(tools.late, said, "what did not open is said");
  assert.equal(tools.wait.follow(() => {}), false, "and the buttons are free");
});

test("what a person took into the hand after a press is not put down by it", (t) => {
  const { list, view, tools, at, set } = phoneRows(t, [fileRow("a.txt")]);
  const dropped = [];
  Object.assign(tools, { accepts: () => true, drop: (_, row) => dropped.push(row) });
  for (const other of [false, true]) {
    tools.hand.take("files", ["x.txt"]);
    set(other ? 3 : 2, [null]);
    clickOn(view, at("a.txt"));
    if (other) tools.hand.take("files", ["y.txt"]);
    list.bring(other ? 3 : 2, [[0, fileRow("a.txt")]]);
  }
  assert.deepEqual([dropped, tools.late], [["a.txt"], 1]);
});

test("a button pressed a third time goes nowhere either", (t) => {
  const { list, view, tools, at, set } = phoneRows(t, [fileRow("a.txt")]);
  tools.width = () => "wide";
  set(2, [null]);
  clickOn(view, at("a.txt"));
  for (let time = 0; time < 3; time += 1) tools.wait.follow(() => assert.fail("the sentence is not read yet"));
  assert.equal(tools.late, 2);
  list.bring(2, [[0, fileRow("a.txt")]]);
  assert.equal(tools.late, 2);
});

test("a double press in a list that opens nothing leaves the button after it alone", (t) => {
  const { list, view, tools, at, set } = phoneRows(t, [fileRow("a.txt")], { opens: false });
  tools.width = () => "wide";
  set(2, [null]);
  clickOn(view, at("a.txt"));
  view.emit("dblclick", {});
  let went = 0;
  tools.wait.follow(() => { went += 1; });
  list.bring(2, [[0, fileRow("a.txt")]]);
  assert.deepEqual([went, tools.late], [1, 0]);
});

test("the keyboard went to a place that nobody has read: another list there is another row", (t) => {
  const { list, view, tools, set, requests } = phoneRows(t, [fileRow("a.txt"), null]);
  tools.width = () => "wide";
  const chosen = () => requests.filter(what => what.rows_chosen).map(what => what.rows_chosen[1].join());
  view.emit("keydown", { key: "End" });
  list.bring(1, [[1, fileRow("b.txt")]]);
  assert.deepEqual(chosen(), ["b.txt"], "in the same list it is the row that the person went to");
  set(2, [fileRow("a.txt"), fileRow("b.txt"), null]);
  view.emit("keydown", { key: "End" });
  set(3, [null, null, null]);
  assert.equal(tools.late, 1, "it is said");
  list.bring(3, [[2, fileRow("new.txt")]]);
  assert.deepEqual(chosen(), ["b.txt"]);
});

test("a press goes with the row that was pressed last, also in another list of the window", (t) => {
  const { list, view, tools, set, requests } = phoneRows(t, [fileRow("a.txt")]);
  tools.width = () => "wide";
  const second = createRows(tools);
  const items = (version) => rowsOf("Places", "list", 1, { choose: "one", version });
  const other = second.root.children[1];
  Object.assign(other, { clientWidth: 286, clientHeight: 250, scrollTop: 0 });
  second.set({ id: "places" }, items(1), [[0, fileRow("home")]]);
  t.after(second.gone);
  const click = (on, key) => {
    const node = on.find(it => it.dataset?.key === key);
    node.dataset.place = "0";
    on.closest = () => node;
    on.emit("click", { pointerType: "mouse" });
  };
  set(2, [null]);
  second.set({ id: "places" }, items(2), []);
  click(view, "a.txt");
  click(other, "home");
  let went = 0;
  tools.wait.follow(() => { went = requests.filter(what => what.rows_chosen).length; });
  list.bring(2, [[0, fileRow("a.txt")]]);
  assert.equal(went, 0, "it is not about this list any more");
  second.bring(2, [[0, fileRow("home")]]);
  assert.equal(went, 1);
  assert.deepEqual(requests.filter(what => what.rows_chosen), [{ rows_chosen: ["places", ["home"]] }]);
});

for (const partial of [false, true]) test("a list whose refresh fails three times disables obsolete actions and offers a working retry"
  + (partial ? " after a partial reply" : ""), async (t) => {
  const { list, tools, at, set, paint, requests } = phoneRows(t, [fileRow("old.txt")]);
  let online = false;
  tools.did = async (what) => {
    requests.push(what);
    if (!online) throw Object.assign(new Error("unavailable"), { status: 503 });
  };
  set(2, partial ? [null, null] : [null]);
  await tick();
  paint();
  // While the refresh is pending, the old row cannot open More or Move.
  const staleMore = at("old.txt").find(node => node.title === "More");
  assert.equal(staleMore.disabled, true);
  staleMore.emit("click");
  assert.equal(tools.menu, undefined);
  // Exhaust all three attempts and the final timer.
  for (let i = 0; i < 3; i += 1) {
    t.mock.timers.tick(5000);
    paint();
    await tick();
  }
  assert.equal(requests.length, 3);
  assert.equal(at("old.txt"), undefined, "the obsolete row is removed after retries fail");
  const retryBar = list.root.find(node => node.className === "s-rows-retry");
  assert.equal(retryBar.hidden, false);
  if (partial) {
    list.bring(2, [[0, fileRow("first.txt")]]);
    paint();
    assert.equal(retryBar.hidden, false, "the second row still needs the same exhausted request");
    assert.equal(requests.length, 3);
  }
  // Restore service and retry without scrolling.
  online = true;
  retryBar.find(node => node.textContent === "Try again").emit("click");
  await tick();
  assert.equal(retryBar.hidden, true);
  assert.equal(requests.length, 4);
  assert.deepEqual(requests.at(-1), { rows_wanted: ["files", 2, 0, partial ? 2 : 1] });
  list.bring(2, [[partial ? 1 : 0, fileRow("new.txt")]]);
  assert.equal(retryBar.hidden, true);
  const freshMore = at("new.txt").find(node => node.title === "More");
  assert.equal(freshMore.disabled, false);
  freshMore.emit("click");
  assert.equal(tools.menu.label, "new.txt");
});

const tripPage = () => makeTripPage(draw);

test("two pages keep a later edit when the first form view beats both receipts", async () => {
  const page = tripPage();
  page.write("first");
  page.submit();
  page.write("second");
  page.submit();
  page.view(2, "first");
  assert.equal(page.input.value, "second");
  await page.answer(0, 2);
  await page.answer(1, 2);
  await page.answer(2, 3);
  await page.answer(3, 3);
  page.view(3, "second");
  assert.equal(page.input.value, "second");
  page.view(4, "first");
  assert.equal(page.input.value, "first", "the other page may deliberately restore the first address");
});

test("two pages use the receipt, even when the last text repeats a previous report", async () => {
  const page = tripPage();
  page.edit("one");
  await page.answer(0, 2);
  page.edit("two");
  await page.answer(1, 3);
  page.view(2, "one");
  assert.equal(page.input.value, "two");
  page.view(4, "one");
  assert.equal(page.input.value, "one");
  page.input.emit("blur");
  assert.equal(page.pending.length, 2, "drawing the other page sends nothing");
});

test("two pages take the newest view after a slow receipt, keeping unsent text local", async () => {
  const page = tripPage();
  page.edit("desk");
  page.view(2, "phone");
  assert.equal(page.input.value, "desk");
  await page.answer(0, 3);
  assert.equal(page.input.value, "desk");
  page.write("draft");
  page.view(4, "phone again");
  assert.equal(page.input.value, "draft");
  assert.equal(page.pending.length, 1);
  page.write("desk");
  page.input.emit("blur");
  assert.equal(page.input.value, "phone again", "undoing the draft leaves the other page's edit");
  assert.equal(page.pending.length, 1);
});

test("two pages keep a form together across a remote update and a second submission", async () => {
  const page = tripPage();
  page.write("desk");
  page.view(2, "phone", true);
  page.submit();
  assert.deepEqual(page.pending.at(-1).what.form_sent, ["trip", [
    { id: "address", value: { text: "desk" } }, { id: "back", value: { on: false } },
  ]]);
  page.view(5, "latest", true);
  await page.answer(0, 3);
  assert.equal(page.input.value, "desk");
  await page.answer(1, 4);
  assert.equal(page.input.value, "latest");
  assert.equal(page.toggle["aria-checked"], "true");
});

test("two pages cannot reverse a second click with a delayed first view", async () => {
  const page = tripPage();
  page.toggle.emit("click");
  page.toggle.emit("click");
  await page.answer(0, 2);
  page.view(2, undefined, true);
  assert.equal(page.toggle["aria-checked"], "false");
  page.view(4, undefined, true);
  await page.answer(1, 3);
  assert.equal(page.toggle["aria-checked"], "true");
});

test("two pages release a waiting switch when the app removes the field with a draft", () => {
  const page = tripPage();
  page.write("unsent");
  page.view(2, "phone", true);
  assert.equal(page.toggle["aria-checked"], "false");
  page.painter.apply({ revision: 3, order: ["trip", "back"], elements: [] });
  assert.equal(page.toggle["aria-checked"], "true");
  assert.deepEqual(page.pending, []);
});

test("two pages release a waiting switch when the app replaces a draft field in place", () => {
  const page = tripPage();
  page.write("unsent");
  page.view(2, undefined, true);
  assert.equal(page.toggle["aria-checked"], "false");
  const address = element("address", "field", field("Address", { kind: "lines" }), { parent: "trip" });
  page.painter.apply({ revision: 3, elements: [address] });
  assert.equal(page.toggle["aria-checked"], "true");
  assert.deepEqual(page.pending, []);
});

test("two pages keep later typing through a delayed view and an app correction", async () => {
  const page = tripPage();
  page.edit("first");
  await page.answer(0, 2);
  page.edit("second");
  await page.answer(1, 3);
  page.view(2, "first");
  assert.equal(page.input.value, "second");
  page.write("still local");
  page.view(3, "second");
  page.view(4, "corrected");
  assert.equal(page.input.value, "still local");
  assert.equal(page.pending.length, 2);
  page.input.emit("blur");
  assert.deepEqual(page.pending[2].what, { typed: ["address", "still local"] });
  await page.answer(2, 5);
  page.view(6, "corrected");
  assert.equal(page.input.value, "corrected");
});

// The first page has never sent the phone's words, so only the receipt tells that
// they are older than its own.
test("two pages keep an accepted edit when the view of an earlier edit of the phone comes late", async () => {
  const page = tripPage();
  page.edit("first");
  await page.answer(0, 2);
  page.edit("second"); // The phone's edit is revision 3 by now.
  await page.answer(1, 4);
  page.view(3, "phone", true);
  assert.equal(page.input.value, "second");
  page.view(4, "second", true);
  assert.equal(page.input.value, "second");
  assert.equal(page.toggle["aria-checked"], "true");
  page.view(5, "phone");
  assert.equal(page.input.value, "phone", "a later edit of the phone still arrives");
  assert.equal(page.pending.length, 2);
});

test("two pages converge on the last accepted text when the phone receives its view first", async () => {
  const desk = tripPage(), phone = tripPage();
  desk.edit("desk");
  phone.edit("phone");
  phone.view(2, "desk");
  assert.equal(phone.input.value, "phone");
  await desk.answer(0, 2);
  desk.view(3, "phone");
  phone.view(3, "phone");
  await phone.answer(0, 3);
  for (const page of [desk, phone]) {
    assert.equal(page.input.value, "phone");
    page.input.emit("blur");
    assert.equal(page.pending.length, 1);
  }
});

twoPageTests({ mounted, draw, tripPage, rowFrames, startDictation });

// The whole window against a Home that keeps what it hears, as the real one does.
async function tripWindow(t) {
  rowFrames(t);
  const { root, over, page } = screenParts();
  const home = createHome();
  const address = element("address", "field", field("Address", { value: "start", kind: "web_address" }));
  home.present([address, element("back", "toggle", { label: "Return", enabled: true, on: false })]);
  const said = [], looks = [], answers = [];
  t.mock.method(globalThis, "fetch", (url, { body }) => {
    if (!body) return url.includes("after=0") && !looks.length ? Promise.resolve(Response.json(home.view(0)))
      : new Promise(resolve => looks.push(after => resolve(Response.json(home.view(after)))));
    said.push(...JSON.parse(body));
    return new Promise((resolve, reject) => answers.push({ reject, ok: (...all) => resolve(Response.json(all)) }));
  });
  const screen = mountScreen({ app: "trip", run: "test" }, {
    token: "test", home: { ask() {} }, areas: { box: new Part("div"), root, over, said: new Part("p") },
  });
  t.after(() => { screen.dispose(); globalThis.document = page; });
  screen.mount(new Part("div"));
  await tick();
  const typed = said.length;
  return {
    home, screen, answers, look: async after => { looks.pop()(after); for (let n = 0; n < 5; n += 1) await tick(); },
    news: () => said.slice(typed).filter(it => (it.did || it.repeat).what.typed || (it.did || it.repeat).what.toggled),
    input: root.find(node => node.tag === "input"), toggle: root.find(node => node.role === "switch"),
  };
}

test("two pages: the window tells its controls how old a view is", async t => {
  const { home, toggle, input, answers, look } = await tripWindow(t);
  while (answers.length) answers.shift().ok({ ok: {} });
  await tick();
  toggle.emit("click");
  assert.equal(toggle["aria-checked"], "true");
  await tick();
  // Another page's look at the switch as it was comes before Home's answer.
  for (const on of [true, false]) home.change("back", { on });
  home.change("address", { value: "phone" });
  await look(1);
  assert.equal(input.value, "phone", "the view is drawn");
  assert.equal(toggle["aria-checked"], "true");
  answers.shift().ok({ ok: { revision: home.revision + 1 } });
  await tick();
  assert.equal(toggle["aria-checked"], "true");
});

test("two pages: words of this page that Home took before are no later words of somebody else", async t => {
  const { input, answers, home, look, news } = await tripWindow(t);
  while (answers.length) answers.shift().ok({ ok: {} });
  await tick();
  const write = async value => { input.value = value; input.emit("input"); input.emit("change"); await tick(); };
  await write("one");
  answers.shift().ok({ ok: { revision: 7 } });
  await tick();
  await write("two");
  answers.shift().reject(new Error("reply lost"));
  await tick();
  home.newer();
  await look(1);
  await tick();
  assert.deepEqual(news().at(-1).repeat.what, { typed: ["address", "two"] });
  assert.equal(news().at(-1).repeat.seen, 7, "the screen of its own last receipt");
});

test("the app never takes the keyboard from somebody who writes again", async () => {
  const page = tripPage();
  page.tools.layers.give = (_, act) => act();
  page.input.focus();
  page.write("first");
  page.submit();
  await page.answer(0, 2);
  await page.answer(1, 2);
  // Before the website is there, they begin the next address.
  page.write("s");
  page.painter.apply({ revision: 3, elements: [], focus: "back" });
  assert.equal(document.activeElement, page.input, "the next letters stay in the field");
  page.write("second");
  page.submit();
  page.painter.apply({ revision: 4, elements: [], focus: "back" });
  assert.equal(document.activeElement, page.toggle, "they are done, so it goes on");
});
