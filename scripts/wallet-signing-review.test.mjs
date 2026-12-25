import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createWalletRequests } from "../capsules/wallet/browser/wallet-requests.js";
import { visibleText } from "../capsules/wallet/browser/wallet-signing-review.js";

class Element {
  children = []; dataset = {}; disabled = false; hidden = false; textContent = "";
  classList = { toggle() {} };
  constructor(tag) { this.tagName = tag.toUpperCase(); }
  append(...nodes) { this.children.push(...nodes); }
  replaceChildren(...nodes) { this.children = nodes; }
  closest(selector) { return selector === "[data-wallet-request-managed-approve]" && this.dataset.walletRequestManagedApprove ? this : null; }
}
globalThis.document = { createElement: tag => new Element(tag) };
globalThis.window = { setTimeout: run => run() };
const tree = node => [node, ...node.children.flatMap(tree)];
const HASH = `0x${"ab".repeat(32)}`;

function card(review, extra = {}) {
  const root = new Element("section"), passkeys = [], calls = [];
  const wallet = createWalletRequests({ requestsNode: root, shellHeaders: headers => headers, showStatus() {},
    notifyHomeSummaryChanged() {}, openApprovalMethod() {}, refreshWalletState: async () => {},
    requestPasskeyStepUp: async (...args) => { passkeys.push(args); return "proof"; },
    fetchJson: async (path, options) => { calls.push([path, JSON.parse(options.body)]); return {}; } });
  wallet.renderRequests([{ request_id: "request:1", status: "pending", intent: "browser_personal_sign", proof_type: "managed_evm",
    capsule_id: "browser", address: "0x1111111111111111111111111111111111111111", chain_namespace: "eip155:20",
    expires_at: Date.now() / 1000 + 600, review_hash: HASH, review, ...extra }]);
  const nodes = tree(root);
  return { root, wallet, passkeys, calls, text: nodes.map(node => node.textContent).join("\n"),
    approve: nodes.find(node => node.dataset.walletRequestManagedApprove) };
}
const transaction = { chain_id: 20, to: "0x2222222222222222222222222222222222222222", value: "0xde0b6b3a7640001",
  gas_limit: "0x5208", gas_price: "0x3b9aca00", nonce: "0x7", data: "0x" };

test("a payment shows recipient, exact amount, chain and highest fee", () => {
  const plain = card({ kind: "payment", transaction }).text;
  assert.match(plain, /^Payment$/m);
  assert.match(plain, /^Payment number\n7 /m);
  assert.match(plain, /^Amount\n1\.000000000000000001 ELA$/m);
  for (const part of [transaction.to, "1.000000000000000001 ELA", "Elastos Smart Chain", "0.000021 ELA (21000 units at 1000000000 wei)", "7 (counted by Home"]) assert.ok(plain.includes(part), part);
  assert.ok(!plain.includes("cannot explain"));
});

test("an instruction to a contract is not called a payment, and stands open under its warning", () => {
  const data = "0xa9059cbb" + "00".repeat(64);
  const { root, text } = card({ kind: "payment", transaction: { ...transaction, value: "0x0", data } });
  const review = tree(root).find(node => node.className === "wallet-request-review");
  assert.deepEqual(review.children.slice(0, 2).map(node => node.textContent), ["Instruction to a contract",
    "This tells a contract to do something. It can move your tokens. Wallet cannot explain what it does. Approve only if you trust the site."]);
  assert.match(text, /^Sent with it\n0 ELA$/m);
  assert.match(text, /^Transaction number\n7 /m);
  assert.doesNotMatch(text, /^(Payment|Amount|Payment number)$/m);
  assert.ok(text.includes(data), "the whole instruction can be read");
  assert.ok(!tree(root).some(node => node.tagName === "DETAILS"), "nothing is folded");
  assert.match(card({ kind: "payment", transaction: { ...transaction, chain_id: 8453, data } }).text, /1\.000000000000000001 ETH/);
});

test("a message is complete, and hidden characters are written out", () => {
  const long = "word ".repeat(1000) + "end";
  const shown = card({ kind: "message", text: long }).text;
  assert.ok(shown.includes(long));
  assert.ok(card({ kind: "message", text: "pay ‮001​" }).text.includes("pay ⟦U+202E⟧001⟦U+200B⟧"));
  assert.match(card({ kind: "message", hex: "0x48ff" }).text, /0x48ff\n.*Wallet cannot read this message/);
  assert.match(card({ kind: "message", hex: "0x" }).text, /This message is empty/);
  assert.match(card({ kind: "message", text: "Hé", from_hex: true }).text, /sent this text as hex/);
  for (const hidden of ["\u0000", "\r", "\t", " ", "­", "͏", "؜", "ᅟ", " ", "⁦", "⠀", "ㅤ", "️", "﻿", "ﾠ", "\u{e0041}", "⟦"]) {
    assert.match(visibleText(`a${hidden}b`), /^a⟦U\+[0-9A-F]+⟧b$/, hidden.codePointAt(0).toString(16));
  }
  assert.equal(visibleText("Zoë, 你好\n\n 🙂"), "Zoë, 你好\n\n 🙂");
});

test("empty lines and spaces cannot push the rest out of sight", () => {
  assert.equal(visibleText(`Sign in${"\n".repeat(31)}Pay all`), "Sign in\n⟦30 empty lines⟧\nPay all");
  assert.equal(visibleText(`Sign in\n \n   \nPay${" ".repeat(400)}all`), "Sign in\n⟦2 lines with only spaces⟧\nPay⟦400 spaces⟧all");
  const { text } = card({ kind: "typed_data", primary_type: "A\nB", domain: [], fields: [{ path: ["x\n\ny"], type: "string", value: `a${"\n".repeat(9)}b` }] });
  assert.ok(text.includes("A⟦new line⟧B") && text.includes("x⟦new line⟧⟦new line⟧y") && text.includes("⟦8 empty lines⟧"));
  // The text is in no box that scrolls, so its end stands above Approve.
  const css = readFileSync(new URL("../capsules/wallet/browser/style.css", import.meta.url), "utf8");
  assert.doesNotMatch(css.match(/\.wallet-signing-text \{[^}]*\}/)[0], /max-height|overflow:|overflow-y/);
});

test("typed data shows every signed field and marks what the site says", () => {
  const { text } = card({ kind: "typed_data", primary_type: "Permit‮", unsigned_fields: true,
    domain: [{ path: ["name"], type: "string", value: "Shop​" }],
    fields: [{ path: ["to", "1"], type: "address", value: transaction.to }, { path: ["note"], type: "string", value: "" }] });
  for (const part of ["The site says it is for", "Shop⟦U+200B⟧", "The site calls it: Permit⟦U+202E⟧", "to › 1 (address)", transaction.to,
    "Empty text", "not part of what you sign", "move your tokens"]) assert.ok(text.includes(part), part);
});

test("the passkey and the approval name the shown request", async () => {
  const { wallet, approve, passkeys, calls } = card({ kind: "message", text: "Hello" });
  await wallet.onRequestClick({ target: approve });
  assert.deepEqual(passkeys, [["wallet.approve", { request_id: "request:1", reason: "Approved in Wallet", review_hash: HASH }]]);
  assert.deepEqual(calls, [["/api/apps/wallet/wallet/managed-approvals/request%3A1/approve",
    { reason: "Approved in Wallet", review_hash: HASH, step_up_token: "proof" }]]);
});

test("without a complete review there is no approval", () => {
  for (const [review, extra] of [[undefined], [{ kind: "other" }], [{ kind: "payment", transaction: { ...transaction, value: "ten" } }],
    [{ kind: "message", text: "Hello" }, { review_hash: undefined }]]) {
    const { approve, text } = card(review, extra);
    assert.equal(approve, undefined);
    assert.match(text, /Wallet cannot show what this would sign.*only reject/);
    assert.match(text, /Reject/);
  }
});

test("Send shows Home's prepared payment and signs only that one", async () => {
  const { createWalletSendFlow } = await import("../capsules/wallet/browser/wallet-send-flow.js");
  const to = transaction.to, calls = [], passkeys = [], modals = [];
  const account = { name: "Main", account_id: "a", chain_namespace: "eip155:20", proof_type: "managed_evm", signing_available: true, assets: [{ symbol: "ELA" }] };
  const make = (tag, text) => Object.assign(new Element(tag), { textContent: text, isConnected: true });
  globalThis.FormData = class { get(name) { return { amount: "1.0", to }[name]; } };
  let submit;
  Element.prototype.addEventListener = (_name, listener) => { submit = listener; };
  const flow = createWalletSendFlow({ METHOD_LABELS: {}, accountDisplayBalance() {}, buildViewAccounts: () => [account], closeModal() {},
    fetchJson: async (path, options) => { const body = JSON.parse(options.body); calls.push([path, body]);
      return path.endsWith("/review") ? { address: "0x1111111111111111111111111111111111111111", review_hash: HASH, review: { kind: "payment", transaction } } : {}; },
    flowRow: (title, _text, run) => Object.assign(make("button", title), { run }), flowStaticRow: (label, value) => make("p", `${label} ${value}`),
    formatAmount: String, getCurrentPrices() {}, getCurrentRequests: () => [], getDisplayCurrency() {}, isPasskeyManagedAccount: () => true,
    modalButton: (text, run) => Object.assign(make("button", text), { run }), notifyHomeSummaryChanged() {},
    openFlowModal: (title, subtitle, rows, actions = []) => modals.push({ title, rows, actions }), readText: String, refreshWalletState: async () => {},
    renderActivity() {}, requestPasskeyStepUp: async (...args) => { passkeys.push(args); return "proof"; }, selectedOrDefaultAccount: () => account,
    setBusy() {}, setCurrentRequests() {}, shellHeaders: headers => headers, shortAddress: () => "short", showStatus() {}, textNode: make, validateAddress: () => true });
  flow.openSendFlow();
  modals.at(-1).rows[0].run();
  submit({ preventDefault() {} });
  await new Promise(resolve => setImmediate(resolve));
  const shown = modals.at(-1), text = shown.rows.flatMap(tree).map(node => node.textContent).join("\n");
  for (const part of [to, "1.000000000000000001 ELA", "0.000021 ELA", "7 (counted by Home"]) assert.ok(text.includes(part), part);
  globalThis.window.setTimeout = () => {};
  await shown.actions.find(action => action.textContent === "Sign").run(new Element("button"));
  const intent = { account_id: "a", chain_namespace: "eip155:20", to, amount: "1.0", review_hash: HASH };
  assert.deepEqual(passkeys, [["wallet.send", intent]]);
  assert.deepEqual(calls.at(-1), ["/api/apps/wallet/wallet/send", { ...intent, step_up_token: "proof" }]);
});
