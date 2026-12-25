// Escape and Cancel close the Wallet sheet even when Delete address opened
// from the accounts face.
import assert from "node:assert/strict";
import test from "node:test";
import { createWalletFlows } from "../capsules/wallet/browser/wallet-flows.js";

function node() {
  return {
    hidden: true,
    dataset: {},
    classList: {
      values: new Set(),
      add(...names) { for (const name of names) this.values.add(name); },
      remove(...names) { for (const name of names) this.values.delete(name); },
      contains(name) { return this.values.has(name); },
    },
    children: [],
    style: {},
    append(...children) { this.children.push(...children); },
    replaceChildren(...children) { this.children = [...children]; },
    setAttribute() {},
    querySelector() { return node(); },
    addEventListener() {},
    focus() {},
    scrollIntoView() {},
    getBoundingClientRect() { return { height: 120 }; },
    offsetWidth: 1,
    scrollHeight: 120,
  };
}

test("closing Delete address hides the Wallet sheet from the accounts face", () => {
  const previousDocument = globalThis.document;
  const previousWindow = globalThis.window;
  const modalNode = node();
  const modalBackdropNode = node();
  const accountsSectionNode = node();
  const accountsBackNode = node();
  globalThis.HTMLElement = class HTMLElement {};
  globalThis.document = {
    documentElement: { dataset: {} },
    activeElement: null,
    createElement: () => node(),
  };
  globalThis.requestAnimationFrame = (fn) => { fn(); return 1; };
  globalThis.window = {
    matchMedia: () => ({ matches: true }),
    clearTimeout() {},
    setTimeout() { return 1; },
    requestAnimationFrame: globalThis.requestAnimationFrame,
  };
  try {
    const flows = createWalletFlows({
      modalNode,
      modalBackdropNode,
      accountsSectionNode,
      accountsBackNode,
      showStatus() {},
    });
    flows.openFlowModal("Delete address", "This Home", [], [], { surface: "accounts" });
    modalNode.hidden = false;
    modalBackdropNode.hidden = false;
    flows.closeModal();
    assert.equal(modalNode.hidden, true, "Delete address closes on Escape or Cancel");
    assert.equal(modalBackdropNode.hidden, true);
  } finally {
    globalThis.document = previousDocument;
    globalThis.window = previousWindow;
  }
});
