// Escape and closing an Inbox confirm sheet always mean no. Native dialogs
// keep the previous returnValue, so every sheet resets it before it opens.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import { spoken } from "./words.mjs";

class FakeDialog {
  constructor() {
    this.returnValue = "";
    this.open = false;
    this.listeners = [];
    this.question = { textContent: "Turn off", dataset: {} };
    this.confirm = { textContent: "Turn off", dataset: {} };
    this.cancel = { focus() {} };
  }
  addEventListener(type, callback, options) {
    this.listeners.push({ type, callback, once: Boolean(options?.once) });
  }
  querySelector(selector) {
    if (selector === '[value="cancel"]') return this.cancel;
    if (selector === "#browser-internet-question") return this.question;
    if (selector === '[value="off"]') return this.confirm;
    return null;
  }
  showModal() {
    this.open = true;
  }
  closeWith(value) {
    if (value !== undefined) this.returnValue = value;
    this.open = false;
    const pending = this.listeners.filter((entry) => entry.type === "close");
    this.listeners = this.listeners.filter((entry) => !(entry.type === "close" && entry.once));
    for (const entry of pending) entry.callback();
  }
}

function inboxContext(dialogs) {
  const nodes = new Map(
    [
      "locked-shell",
      "inbox-shell",
      "status-text",
      "pending-count",
      "review-count",
      "refresh",
      "entry-rows",
      "entry-detail",
      "entry-split",
      "question",
      "empty-state",
      "empty-title",
      "list-title",
    ].map((id) => [id, {
      classList: { add() {}, remove() {}, toggle() {} },
      dataset: {},
      hidden: false,
      textContent: "",
      children: [],
      append() {},
      appendChild() {},
      replaceChildren() {},
      addEventListener() {},
      setAttribute() {},
      querySelectorAll() { return []; },
    }]),
  );
  const topFrame = { postMessage() {} };
  const context = {
    console,
    document: {
      hidden: false,
      documentElement: { dataset: {} },
      getElementById(id) {
        return nodes.get(id) || null;
      },
      querySelector(selector) {
        return dialogs.get(selector) || null;
      },
      querySelectorAll() {
        return [];
      },
      addEventListener() {},
      createElement() {
        return {
          classList: { add() {}, remove() {}, toggle() {} },
          dataset: {},
          children: [],
          append() {},
          appendChild() {},
          setAttribute() {},
          addEventListener() {},
        };
      },
    },
    window: {
      crypto: { randomUUID: () => "inbox-confirm-sheet" },
      location: {
        search: "?home_origin=http%3A%2F%2Flocalhost%3A61180",
        hash: "#home_token=inbox-test-token",
      },
      top: topFrame,
      parent: topFrame,
      addEventListener() {},
      removeEventListener() {},
      setInterval() { return 1; },
      setTimeout() { return 1; },
      clearTimeout() {},
    },
    URLSearchParams,
    Intl,
    Date,
    Promise,
    setTimeout,
    clearTimeout,
    fetch: async () => ({
      ok: true,
      status: 200,
      async json() {
        return { notifications: { entries: [] } };
      },
      async text() {
        return "";
      },
    }),
  };
  vm.runInNewContext(spoken(readFileSync(new URL("../scripts/fixtures/former-pages/inbox/browser/inbox.js", import.meta.url), "utf8")), context, {
    filename: "scripts/fixtures/former-pages/inbox/browser/inbox.js",
  });
  return context;
}

async function settle() {
  for (let attempt = 0; attempt < 8; attempt += 1) {
    await Promise.resolve();
  }
}

test("Escape on a second Stop sharing sheet means no", async () => {
  const dialog = new FakeDialog();
  const context = inboxContext(new Map([["#public-metadata-confirm", dialog]]));
  const first = context.confirmPublicMetadataStop();
  dialog.closeWith("stop");
  assert.equal(await first, true);

  const second = context.confirmPublicMetadataStop();
  await settle();
  assert.equal(dialog.returnValue, "cancel", "opening the sheet resets the previous yes");
  dialog.closeWith();
  assert.equal(await second, false, "Escape after a prior Stop sharing still means no");
});

test("Cancel and closing every Inbox confirm sheet mean no", async () => {
  const metadata = new FakeDialog();
  const browser = new FakeDialog();
  const wallet = new FakeDialog();
  const context = inboxContext(new Map([
    ["#public-metadata-confirm", metadata],
    ["#browser-internet-confirm", browser],
    ["#walletconnect-internet-confirm", wallet],
  ]));

  const stop = context.confirmPublicMetadataStop();
  metadata.closeWith("cancel");
  assert.equal(await stop, false);

  const browserOff = context.confirmInternetOff("browser");
  browser.closeWith();
  assert.equal(await browserOff, false);

  const walletOff = context.confirmInternetOff("walletconnect");
  wallet.closeWith("cancel");
  assert.equal(await walletOff, false);

  const browserYes = context.confirmInternetOff("browser");
  browser.closeWith("off");
  assert.equal(await browserYes, true);
  const browserAgain = context.confirmInternetOff("browser");
  browser.closeWith();
  assert.equal(await browserAgain, false, "Escape after a prior turn-off still means no");
});

test("a second confirm while the sheet is open means no", async () => {
  const dialog = new FakeDialog();
  const context = inboxContext(new Map([["#public-metadata-confirm", dialog]]));
  const first = context.confirmPublicMetadataStop();
  assert.equal(dialog.open, true);
  assert.equal(await context.confirmPublicMetadataStop(), false);
  dialog.closeWith("stop");
  assert.equal(await first, true);
});
