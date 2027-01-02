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

test("a payment that MetaMask signs is said in coins", async () => {
  const payment = { ...transaction, chain_id: 8453, from: "0x1111111111111111111111111111111111111111",
    value: `0x${(5n * 10n ** 16n).toString(16)}` };
  for (const app of ["wallet"]) {
    const { metamaskPayment } = await import(`../capsules/${app}/browser/transaction-text.js`);
    const lines = metamaskPayment(payment, HASH).split("\n");
    assert.ok(lines.includes("Amount 0.05 ETH · Nonce 7"), lines.join("\n"));
    assert.ok(lines.includes("Highest fee, without Base's extra charge 0.000021 ETH (21000 units at 1000000000 wei)"), lines.join("\n"));
    assert.ok(lines.includes(`To ${payment.to}`) && lines.includes("Data 0x") && lines.includes(`Hash ${HASH}`));
    assert.match(metamaskPayment({ ...payment, chain_id: 5 }, HASH), /^Amount 50000000000000000 of the smallest unit /m);
  }
});

test("on Base the fee says that Base adds a charge", () => {
  const labels = chain_id => tree(card({ kind: "payment", transaction: { ...transaction, chain_id } }).root)
    .filter(node => node.tagName === "DT").map(node => node.textContent);
  assert.ok(labels(8453).includes("Highest fee, without Base's extra charge"));
  assert.ok(!labels(8453).includes("Highest fee"));
  assert.ok(labels(20).includes("Highest fee"));
});

test("Send says how much more Base takes, and says so when that is not known", () => {
  const shown = extra => {
    const { text } = card({ kind: "payment", transaction: { ...transaction, chain_id: 8453 }, ...extra });
    return text;
  };
  const known = shown({ extra_fee: "0x2540be400" });
  assert.match(known, /^Highest fee, with Base's extra charge\n0\.00002101 ETH$/m);
  assert.match(known, /^Base's extra charge\n0\.00000001 ETH \(twice of what Base asks now, because it changes\)$/m);
  const unknown = shown({ extra_fee: null });
  assert.match(unknown, /^Highest fee, without Base's extra charge\n0\.000021 ETH$/m);
  assert.match(unknown, /^Base's extra charge\nNot known\. Home could not look it up, so this payment can cost more than the fee above\.$/m);
  // Nobody asked Base for a site's request.
  assert.doesNotMatch(shown({}), /^Base's extra charge$/m);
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

test("a purchase in Marketplace shows price, receiver, chain and what one gets", () => {
  const seller = "0x4444444444444444444444444444444444444444", contract = transaction.to, data = `0xf7580ad9${"00".repeat(160)}`;
  const none = "0x0000000000000000000000000000000000000000", token = "0x6666666666666666666666666666666666666666";
  const pay = { ...transaction, chain_id: 8453, value: "0x2386f26fc10000", data };
  const buy = { step: "buy", seller, price: "0x2386f26fc10000", pay_token: none, app: "pro-notes" };
  const shown = card({ kind: "payment", transaction: pay, purchase: buy });
  for (const line of ["Purchase", "You pay\n0.01 ETH", `Receiver\n${seller}`, "You get\nOne pass for pro-notes", "Chain\nBase",
    `Through the contract\n${contract}`]) assert.ok(shown.text.includes(line), line);
  assert.ok(shown.text.includes(data), "the whole instruction can be read");
  assert.ok(!shown.text.includes("cannot explain"));
  assert.ok(shown.approve);
  // With a token the coins that are sent along are none, so the price must not be read from them.
  const usdc = { ...buy, price: "0x4c4b40", pay_token: token, currency: { symbol: "USDC", decimals: 6 } };
  const inToken = { ...pay, value: "0x0" };
  assert.match(card({ kind: "payment", transaction: inToken, purchase: usdc }).text, /^You pay\n5 USDC$/m);
  assert.match(card({ kind: "payment", transaction: inToken, purchase: { ...usdc, currency: undefined } }).text,
    /^You pay\n5000000 of the smallest unit of 0x6666/m);
  const allow = card({ kind: "payment", transaction: inToken, purchase: { ...usdc, step: "allow" } }).text;
  assert.match(allow, /^Allow a payment$/m);
  assert.match(allow, /^You allow\n5 USDC$/m);
  assert.match(allow, /asks you once more before you pay/);
  assert.match(card({ kind: "payment", transaction: pay, purchase: { ...buy, app: null } }).text, /^You get\nAccess to one item$/m);
  // What cannot be shown has no Approve.
  assert.equal(card({ kind: "payment", transaction: pay, purchase: { ...buy, price: "much" } }).approve, undefined);
});

test("putting the pass of an app up for sale shows the app, the price, the number and the fee", () => {
  const channel = transaction.to, token = "0x6666666666666666666666666666666666666666", data = `0x47cbeeb4${"00".repeat(160)}`;
  const mint = { ...transaction, chain_id: 8453, value: "0x0", data };
  const sell = { step: "sell", app: "pro-notes\u202e", price: "0x4c4b40", copies: "0x64", pay_token: token, channel,
    currency: { symbol: "USDC", decimals: 6 } };
  const shown = card({ kind: "payment", transaction: mint, purchase: sell });
  for (const line of ["Put a pass up for sale", "App\npro-notes⟦U+202E⟧", "Price of one pass\n5 USDC", "Number of passes\n100", "Chain\nBase",
    `In the channel\n${channel}`, "You pay only the fee now. You get 95 percent of each sale, and the market keeps 5."]) assert.ok(shown.text.includes(line), line);
  assert.ok(shown.text.includes(data), "the whole instruction can be read");
  assert.doesNotMatch(shown.text, /^(You pay|Receiver|You allow)$/m);
  assert.ok(shown.approve);
  assert.equal(card({ kind: "payment", transaction: mint, purchase: { ...sell, copies: "many" } }).approve, undefined);
});

test("a signature that Wallet cannot explain is loud: danger first, no is the large button, Approve last", () => {
  const data = "0xa9059cbb" + "00".repeat(64);
  for (const review of [{ kind: "payment", transaction: { ...transaction, value: "0x0", data } }, { kind: "message", hex: "0x48ff" },
    { kind: "typed_data", primary_type: "Permit", domain: [], fields: [{ path: ["value"], type: "uint256", value: "1" }] }]) {
    const { root, text, approve } = card(review, { requesting_origin: "https://flower-swap.example" });
    const nodes = tree(root), at = predicate => nodes.findIndex(predicate);
    const order = [at(node => node.textContent === "This could take your money"), at(node => node.dataset.walletRequestReject),
      at(node => node.dataset.walletReadAll), at(node => node.className === "wallet-request-review"), nodes.indexOf(approve)];
    assert.ok(order.every((place, index) => place > (index ? order[index - 1] : 0)), `${review.kind}: ${order}`);
    assert.match(text, /A website wants you to sign something Wallet cannot explain\. If you did not expect this, say no\./);
    const no = nodes.filter(node => node.dataset.walletRequestReject);
    assert.deepEqual(no.map(node => [node.textContent, node.className]), Array(2).fill(["Don’t sign", "wallet-button"]));
    assert.equal(approve.className, "wallet-button wallet-button-secondary");
  }
  for (const review of [{ kind: "payment", transaction }, { kind: "message", text: "Hello" }, { kind: "message", hex: "0x" }]) {
    const { text, approve } = card(review);
    assert.doesNotMatch(text, /This could take your money/);
    assert.equal(approve.className, "wallet-button");
    assert.match(text, /^Reject$/m);
  }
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
  const account = { name: "Main", account_id: "a", address: "0x1111111111111111111111111111111111111111", chain_namespace: "eip155:20", proof_type: "managed_evm", signing_available: true, assets: [{ symbol: "ELA" }, { symbol: "ETH" }] };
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
  assert.deepEqual(shown.actions.map(action => action.textContent), ["Back", "Send 1.000000000000000001 ELA"], "the button says what it does");
  await shown.actions[1].run(new Element("button"));
  const intent = { account_id: "a", chain_namespace: "eip155:20", to, amount: "1.0", review_hash: HASH };
  assert.deepEqual(passkeys, [["wallet.send", intent]]);
  assert.deepEqual(calls.at(-1), ["/api/apps/wallet/wallet/send", { ...intent, step_up_token: "proof" }]);
});
