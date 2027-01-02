import assert from "node:assert/strict";
import test from "node:test";

import { createWalletRequests } from "../capsules/wallet/browser/wallet-requests.js";

class Element {
  children = [];
  dataset = {};
  disabled = false;
  hidden = false;
  textContent = "";
  classList = { toggle() {} };
  constructor(tag) { this.tagName = tag.toUpperCase(); }
  append(...nodes) { this.children.push(...nodes); }
  replaceChildren(...nodes) { this.children = nodes; }
  setAttribute() {}
}

globalThis.document = { createElement: (tag) => new Element(tag) };
globalThis.window = { setTimeout: (run) => run() };

const tree = (node) => [node, ...node.children.flatMap(tree)];

test("a pending WalletConnect request offers Open WalletConnect", () => {
  const root = new Element("section");
  const wallet = createWalletRequests({
    requestsNode: root,
    shellHeaders: (headers) => headers,
    showStatus() {},
    notifyHomeSummaryChanged() {},
    openApprovalMethod() {},
    refreshWalletState: async () => {},
    requestPasskeyStepUp: async () => "proof",
    fetchJson: async () => ({}),
  });
  wallet.renderRequests([{
    request_id: "request:wc",
    status: "pending",
    intent: "transaction_intent",
    proof_type: "siwe",
    connector_id: "wallet-walletconnect",
    capsule_id: "wallet",
    address: "0x1111111111111111111111111111111111111111",
    chain_namespace: "eip155:20",
    expires_at: Date.now() / 1000 + 600,
  }]);
  const buttons = tree(root).filter((node) => node.tagName === "BUTTON");
  const open = buttons.find((button) => button.dataset.walletOpenMethod === "wallet-walletconnect");
  assert.ok(open, "the card offers a way to open WalletConnect");
  assert.equal(open.textContent, "Open WalletConnect");
  assert.ok(buttons.some((button) => button.dataset.walletRequestReject === "request:wc"));
});
