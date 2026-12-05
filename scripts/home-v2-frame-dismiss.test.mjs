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

function host() {
  const frame = control("section");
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
    ["showV2App", "homeV2CloseButton", "dismissHomeV2Frame", "onHomeV2FrameEscape", "bindHomeV2FrameDismiss"]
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
