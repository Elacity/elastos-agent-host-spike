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

// The real host functions drive the real renderer.
test("neither a closed document nor its late answer shows when the next one opens", async () => {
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
  const { context } = host(panel);
  const words = (item) => (item.textContent || "") + (item.children || []).map(words).join(" ");
  const visible = () => (panel.hidden ? "" : words(panel));
  const asked = [];
  const timer = startHomeFrame(panel, (_signal, after) => {
    if (!panel.dataset.app) return Promise.resolve({ revision: 0, nodes: [] });
    return new Promise((answer) => asked.push({ after, answer }));
  }, 60000, {
    deadlineMs: 60000,
    onRefresh: (repoll) => { context.repoll = repoll; vm.runInContext("refreshV2Frame = repoll", context); },
  });
  const settle = () => new Promise((resolve) => setTimeout(resolve, 5));
  const page = (revision, text) => ({ revision, nodes: [{ kind: "paragraph", spans: [{ style: "plain", text }] }] });
  try {
    await settle();
    context.showV2App("documents", true);
    await settle();
    asked[0].answer(page(3, "first document"));
    await settle();
    assert.match(visible(), /first document/);

    // Closed: gone at once, not on the next poll.
    context.showV2App("");
    assert.doesNotMatch(words(panel), /first document/);
    await settle();
    context.showV2App("documents", true);
    assert.doesNotMatch(words(panel), /first document/);
    await settle();
    assert.equal(asked[1].after, 3, "the app still holds the first document's frame");

    // Another document while it shows and a read is out.
    context.showV2App("documents", true);
    await settle();
    assert.equal(asked.length, 3);
    asked[1].answer(page(4, "second document"));
    await settle();
    assert.doesNotMatch(words(panel), /second document/);
    asked[2].answer(page(5, "third document"));
    await settle();
    assert.match(visible(), /third document/);

    // Clicking the same app again hands it nothing new: what it shows stays.
    context.showV2App("documents");
    assert.match(visible(), /third document/);
    await settle();
    assert.equal(asked[3].after, 0);
  } finally {
    for (const { answer } of asked) answer(page(6, ""));
    clearInterval(timer);
  }
});
