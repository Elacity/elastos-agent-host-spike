import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const hostSource = readFileSync(new URL("../capsules/home/browser/home-shell-host.js", import.meta.url), "utf8");

function sourceFunction(name) {
  const start = hostSource.indexOf(`function ${name}(`);
  assert.ok(start >= 0, name);
  return hostSource.slice(start, hostSource.indexOf("\n}", start) + 2);
}

function control(tag) {
  const listeners = new Map();
  return {
    tag,
    children: [],
    dataset: {},
    hidden: false,
    textContent: "",
    type: "",
    focused: false,
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
    appendChild(child) {
      this.children.push(child);
      return child;
    },
    focus() {
      this.focused = true;
    },
    click() {
      for (const fn of listeners.get("click") || []) fn({ type: "click" });
    },
    keydown(event) {
      for (const fn of listeners.get("keydown") || []) fn(event);
    },
  };
}

function host(frame = control("section")) {
  frame.hidden = true;
  const close = control("button");
  close.type = "button";
  close.dataset.framePart = "close";
  close.textContent = "Close";
  frame.appendChild(close);
  const windowListeners = new Map();
  const context = vm.createContext({
    homeV2Frame: frame,
    homeV2FrameStatus: { textContent: "" },
    window: {
      addEventListener(type, fn) {
        if (!windowListeners.has(type)) windowListeners.set(type, []);
        windowListeners.get(type).push(fn);
      },
    },
  });
  vm.runInContext('let shownV2App = ""; let refreshV2Frame = null;', context);
  vm.runInContext(
    ["showV2App", "homeV2CloseButton", "dismissHomeV2Frame", "acceptDesktopEscape", "onHomeV2FrameEscape", "bindHomeV2FrameDismiss"]
      .map(sourceFunction)
      .join("\n"),
    context,
  );
  context.bindHomeV2FrameDismiss();
  return { context, frame, close, windowListeners };
}

function openDocuments(hostFrame) {
  hostFrame.context.showV2App("documents");
  assert.equal(hostFrame.frame.hidden, false);
  assert.equal(hostFrame.frame.dataset.app, "documents");
  assert.equal(vm.runInContext("shownV2App", hostFrame.context), "documents");
}

test("Home's Close button on the Documents frame calls showV2App(\"\")", () => {
  const opened = host();
  openDocuments(opened);
  assert.equal(opened.close.textContent, "Close");
  assert.equal(opened.close.focused, true);
  opened.close.click();
  assert.equal(vm.runInContext("shownV2App", opened.context), "");
  assert.equal(opened.frame.hidden, true);
  assert.equal(opened.frame.dataset.app, undefined);
});

test("Escape from Desktop dismisses the frame and leaves the resident running", () => {
  const opened = host();
  openDocuments(opened);
  assert.equal(opened.context.acceptDesktopEscape(
    { kind: "shell-frame", targetId: "home-gui" },
    { type: "home:dismiss-v2-frame", homeToken: "token" },
  ), true);
  assert.equal(vm.runInContext("shownV2App", opened.context), "");
  assert.equal(opened.frame.hidden, true);
  assert.equal(opened.context.acceptDesktopEscape(
    { kind: "app-frame", targetId: "home-gui" },
    { type: "home:dismiss-v2-frame", homeToken: "token" },
  ), false);
  assert.equal(opened.context.acceptDesktopEscape(
    { kind: "shell-frame", targetId: "home-gui" },
    { type: "home:dismiss-v2-frame", homeToken: "token", extra: true },
  ), false);
  const shell = readFileSync(new URL("../capsules/home-gui/browser/home-gui-shell.js", import.meta.url), "utf8");
  assert.match(shell, /postToHome\(\{ type: "home:dismiss-v2-frame" \}\)/);
  assert.match(shell, /tag === "input" \|\| tag === "textarea"/);
  assert.match(hostSource, /function dismissHomeV2Frame\(\) \{\n  showV2App\(""\);\n\}/);
});

test("a Documents launch refusal names Library and a refused URI stays on screen", () => {
  const windows = readFileSync(new URL("../capsules/home-gui/browser/shell-windows.js", import.meta.url), "utf8");
  const start = windows.indexOf("function launchFailureError(");
  assert.ok(start >= 0);
  const refusalStart = windows.indexOf("function refusalText(");
  assert.ok(refusalStart > start);
  const body = windows.slice(start, windows.indexOf("\nfunction launchDidFail(", refusalStart));
  const context = vm.createContext({});
  vm.runInContext(body, context);
  const missing = context.launchFailureError({
    target: "documents",
    launch_status: "failed",
    launch_detail: "runtime launch failed (400 Bad Request): documents launch requires a selected document",
  });
  assert.equal(missing.userMessage, "Open a file from Library.");
  const other = context.launchFailureError({
    target: "library",
    launch_status: "failed",
    launch_detail: "library did not start",
  });
  assert.equal(other.userMessage, undefined);
  const http = new Error('request failed: 400 Bad Request {"error":"document_launch_uri_unauthorized"}');
  http.status = 400;
  assert.equal(context.refusalText(http), "document_launch_uri_unauthorized");
  assert.equal(context.refusalText(new Error("request failed: 500 Internal Server Error")), "");
  assert.equal(missing.userMessage, "Open a file from Library.");
  assert.match(windows, /status === 401 \|\| status === 403/);
  assert.doesNotMatch(windows, /status === 400/);
});

test("Escape on the Documents frame calls showV2App(\"\")", () => {
  const opened = host();
  openDocuments(opened);
  let prevented = false;
  opened.frame.keydown({ key: "Tab", preventDefault() { prevented = true; } });
  assert.equal(prevented, false);
  assert.equal(vm.runInContext("shownV2App", opened.context), "documents");
  opened.frame.keydown({ key: "Escape", preventDefault() { prevented = true; } });
  assert.equal(prevented, true);
  assert.equal(vm.runInContext("shownV2App", opened.context), "");
  assert.equal(opened.frame.hidden, true);
  assert.equal(opened.frame.dataset.app, undefined);
});

// The real host functions drive the real renderer. Every document opening has
// its own id, and only the frame of the current one is ever painted.
async function openings() {
  const { startHomeFrame } = await import("../capsules/home/browser/home-frame.js");
  const doc = { body: {}, activeElement: null, createElement: (tag) => node(tag) };
  function node(tag) {
    const made = control(tag);
    return Object.assign(made, {
      ownerDocument: doc,
      style: {},
      setAttribute(name, value) { if (name === "hidden") made.hidden = true; else made[name] = value; },
      removeAttribute(name) { if (name === "hidden") made.hidden = false; else delete made[name]; },
      getAttribute: (name) => made[name] ?? null,
      replaceChildren(...next) { made.children = next; },
      remove() {},
      append(...next) { made.children.push(...next); },
      insertBefore(child) { made.children.unshift(child); },
      contains: () => false,
      querySelector: () => null,
      querySelectorAll: () => [],
      removeEventListener() {},
    });
  }
  const panel = node("section");
  const { context, close } = host(panel);
  // A browser gives the focus to a control only while it is shown.
  close.focus = () => { if (!panel.hidden) doc.activeElement = close; };
  const page = { panel, doc, close, asked: [], background: false };
  startHomeFrame(panel, () => {
    if (!panel.dataset.app) return Promise.resolve({ revision: 0, nodes: [] });
    return new Promise((answer) => page.asked.push({ opening: panel.dataset.opening, answer }));
  }, 2000, {
    hidden: () => page.background,
    setInterval: (tick) => { page.poll = tick; return 0; },
    setTimeout: () => 0,
    clearTimeout: () => {},
    onRefresh: (repoll) => { context.repoll = repoll; vm.runInContext("refreshV2Frame = repoll", context); },
  });
  const settle = () => new Promise((resolve) => setTimeout(resolve, 2));
  const words = (item) => (item.textContent || "") + (item.children || []).map(words).join(" ");
  page.shows = () => words(panel);
  page.open = async (opening) => { context.showV2App("documents", opening); await settle(); };
  page.shut = async () => { context.showV2App(""); await settle(); };
  page.answer = async (index, text) => {
    page.asked[index].answer(text === ""
      ? { revision: 0, nodes: [] }
      : { revision: index + 1, nodes: [{ kind: "paragraph", spans: [{ style: "plain", text }] }] });
    await settle();
  };
  page.tick = async () => { page.poll(); await settle(); };
  await settle();
  await page.open("one");
  await page.answer(0, "first document");
  assert.match(page.shows(), /first document/);
  return page;
}

test("a closed document is gone at once and never greets the next opening", async () => {
  const page = await openings();
  await page.shut();
  assert.doesNotMatch(page.shows(), /first document/);
  await page.open("two");
  assert.doesNotMatch(page.shows(), /first document/);
  assert.equal(page.asked[1].opening, "two");
  await page.answer(1, "second document");
  assert.match(page.shows(), /second document/);
});

test("no answer asked for by an earlier opening is painted, however it is late", async () => {
  // Still out when the next document opens.
  const page = await openings();
  await page.tick();
  await page.open("two");
  await page.answer(1, "first document");
  assert.doesNotMatch(page.shows(), /first document/);

  // In hand in the very moment the next one opens.
  page.asked[2].answer({ revision: 9, nodes: [{ kind: "paragraph", spans: [{ style: "plain", text: "second document" }] }] });
  await null;
  await page.open("three");
  assert.doesNotMatch(page.shows(), /second document/);

  // Out while the person is in another tab.
  page.background = true;
  await page.open("four");
  await page.answer(3, "third document");
  page.background = false;
  await page.tick();
  assert.doesNotMatch(page.shows(), /third document/);
  assert.equal(page.asked.at(-1).opening, "four");
});

test("a slow document shows nothing until it paints, for as long as that takes", async () => {
  const page = await openings();
  await page.open("two");
  for (let index = 1; index <= 5; index += 1) {
    await page.answer(index, "");
    assert.doesNotMatch(page.shows(), /first|second/);
    await page.tick();
    assert.equal(page.asked[index + 1].opening, "two");
  }
  await page.answer(6, "second document");
  assert.match(page.shows(), /second document/);
});

test("opening a document gives Close the keyboard, and leaves someone who moved on", async () => {
  const page = await openings();
  const desktop = { tag: "iframe" };
  page.doc.activeElement = desktop;
  await page.open("two");
  assert.equal(page.doc.activeElement, page.close);
  await page.answer(1, "second document");
  assert.equal(page.doc.activeElement, page.close);
  await page.open("three");
  page.doc.activeElement = desktop;
  await page.answer(2, "third document");
  assert.equal(page.doc.activeElement, desktop);
});

test("opening the same running app again keeps what it shows", async () => {
  const page = await openings();
  await page.open("one");
  assert.match(page.shows(), /first document/);
});
