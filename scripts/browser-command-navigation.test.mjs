import assert from "node:assert/strict";
import fs from "node:fs";
import test from "node:test";
import vm from "node:vm";
import { walletInitScript } from "./browser-selkies-control-service.mjs";

const source = fs.readFileSync(new URL("./browser-selkies-control-service.mjs", import.meta.url), "utf8");
const commandSource = source.slice(
  source.indexOf("async function applyBrowserCommand("),
  source.indexOf("\nfunction isRecoverableCommandNavigationFailure("),
);

function commandHarness({ navigationError = null } = {}) {
  let pendingDomEvent = false;
  let elapsedMs = 0;
  const calls = [];
  const state = { url: "https://example.test/next", title: "Next" };
  const cdp = {
    async request(method) {
      calls.push(method);
      if (method === "Page.getNavigationHistory") {
        return { currentIndex: 1, entries: [{ id: 1 }, { id: 2 }, { id: 3 }] };
      }
      if (["Page.reload", "Page.navigateToHistoryEntry"].includes(method)) pendingDomEvent = true;
      return {};
    },
    async waitForEvent(method, timeoutMs) {
      calls.push(method);
      if (pendingDomEvent) {
        pendingDomEvent = false;
        return {};
      }
      elapsedMs += timeoutMs;
      throw new Error("event timed out");
    },
  };
  const context = vm.createContext({
    validateBrowserNavigationUrl: (url) => new URL(url).href,
    withBrowserCdp: async (_page, _timeout, action) => action(cdp),
    ensureBrowserFileChooserInterception: async () => {},
    installWalletBridge: async () => null,
    normalizeWalletBridge: (wallet) => wallet,
    navigateInitialBrowserPage: async () => {
      if (navigationError) throw navigationError;
      // The navigation observer consumes the document event before returning.
      pendingDomEvent = true;
      await cdp.waitForEvent("Page.domContentEventFired", 15000);
      return {};
    },
    assertBrowserNavigationSucceeded: () => {},
    projectAndLogRuntimeProxyOnlineState: async () => {},
    refreshBrowserPageState: async () => state,
    assertBrowserStateDidNotLandOnErrorPage: () => {},
    isRecoverableCommandNavigationFailure: () => false,
  });
  vm.runInContext(`${commandSource}\nthis.runCommand = applyBrowserCommand;`, context);
  const page = { debugger_url: "ws://example.test/devtools/page/1" };
  return {
    page, calls, state,
    elapsedMs: () => elapsedMs,
    run: (command) => context.runCommand(
      { browserControl: { timeoutMs: 20000 }, runtimeFetchProxyUrl: "http://runtime.test" },
      page, { command, url: state.url }, 20000,
    ),
  };
}

test("completed navigation returns page state without an extra event timeout", async () => {
  const harness = commandHarness();
  assert.equal(await harness.run("navigate"), harness.state);
  assert.equal(harness.elapsedMs(), 0, "a settled page must return without waiting for another DOM event");
  assert.equal(harness.page.navigationInProgress, false);
});

for (const command of ["reload", "back", "forward"]) {
  test(`${command} still consumes its own navigation event`, async () => {
    const harness = commandHarness();
    assert.equal(await harness.run(command), harness.state);
    assert.equal(harness.elapsedMs(), 0);
    assert.equal(harness.calls.filter((method) => method === "Page.domContentEventFired").length, 1);
  });
}

test("terminal navigation failure preserves the error and clears in-progress state", async () => {
  const error = new Error("destination policy denied");
  const harness = commandHarness({ navigationError: error });
  await assert.rejects(harness.run("navigate"), (actual) => actual === error);
  assert.equal(harness.elapsedMs(), 0);
  assert.equal(harness.page.navigationInProgress, false);
});

function formPage(baseTarget) {
  const capture = [], bubble = [], windowBubble = [], timers = [], posts = [];
  class Element {
    hasAttribute(name) { return Object.hasOwn(this, name); }
    getAttribute(name) { return this[name] ?? null; }
    setAttribute(name, value) { this[name] = value; }
    removeAttribute(name) { delete this[name]; }
  }
  class HTMLFormElement extends Element {
    submit() { posts.push(this.target); }
  }
  class Document {
    addEventListener(type, listener, capturing) {
      if (type === "submit") (capturing ? capture : bubble).push(listener);
    }
    querySelector(selector) {
      assert.equal(selector, "base[target]");
      return baseTarget ? { target: baseTarget } : null;
    }
  }
  const document = new Document();
  const window = {
    length: 0,
    get top() { return this; },
    addEventListener(type, listener) {
      if (type === "submit") windowBubble.push(listener);
    },
  };
  const page = vm.createContext({
    document, window, Document, Element, HTMLFormElement, ShadowRoot: class {}, ethereum: { isElastOS: true },
    setTimeout: (callback) => timers.push(callback),
  });
  vm.runInContext(walletInitScript({}), page);
  const form = new HTMLFormElement(), button = new Element();
  function submit(handler, target = form) {
    const event = {
      target, submitter: button, defaultPrevented: false, cancelBubble: false,
      preventDefault() { this.defaultPrevented = true; },
      stopPropagation() { this.cancelBubble = true; },
    };
    for (const listener of capture) listener(event);
    handler?.(event);
    if (!event.cancelBubble) for (const listener of bubble) listener(event);
    if (!event.cancelBubble) for (const listener of windowBubble) listener(event);
    if (target === form && !event.defaultPrevented) posts.push(button.formtarget ?? form.target);
  }
  return { form, button, document, submit, posts, restore: () => timers.splice(0).forEach(run => run()) };
}

test("a form handler can cancel or select a new window at submit time", () => {
  const { form, submit, posts, restore } = formPage();
  submit(event => { form.target = "_blank"; event.preventDefault(); });
  assert.deepEqual(posts, []);
  assert.equal(form.target, "_blank");
  form.removeAttribute("target");
  submit(() => { form.target = "_blank"; });
  assert.deepEqual(posts, ["_top"]);
  restore();
  assert.equal(form.target, "_blank");
});

test("a delegated document handler can select a new window at submit time", () => {
  const { document, form, submit, posts, restore } = formPage();
  document.addEventListener("submit", event => { event.target.target = "_blank"; });
  submit();
  assert.deepEqual(posts, ["_top"]);
  restore();
  assert.equal(form.target, "_blank");
});

test("a form that stops propagation still posts in the one window", () => {
  const { form, submit, posts, restore } = formPage();
  form.target = "_blank";
  submit(event => event.stopPropagation());
  assert.deepEqual(posts, ["_top"]);
  restore();
  assert.equal(form.target, "_blank");
});

test("a form that stays on the page keeps the target selected during submit", () => {
  const { form, submit, posts, restore } = formPage();
  form.target = "_blank";
  submit(() => { form.target = "popup"; });
  assert.deepEqual(posts, ["_top"]);
  restore();
  assert.equal(form.target, "popup");
});

test("empty form and button targets use the base target on a single page", () => {
  const { form, button, submit, posts, restore } = formPage("_blank");
  form.target = "";
  form.submit();
  restore();
  assert.equal(form.target, "");
  form.target = "_self";
  button.formtarget = "";
  submit();
  assert.deepEqual(posts, ["_top", "_top"]);
  restore();
  assert.equal(button.formtarget, "");
  assert.equal(form.target, "_self");
});

test("a synthetic submit on the document is ignored", () => {
  const { document, submit, posts } = formPage();
  submit(null, document);
  assert.deepEqual(posts, []);
});
