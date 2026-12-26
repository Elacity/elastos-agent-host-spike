// Wallet reads and shows amounts as the person's device writes numbers.
import assert from "node:assert/strict";
import test from "node:test";
import { amountHint, formatAmount, formatMoney, typedAmount } from "../capsules/wallet/browser/wallet-format.js";

/** Runs `body` on a device of this language. */
async function onDevice(language, body) {
  const { NumberFormat } = Intl;
  Intl.NumberFormat = function (locale, options) { return new NumberFormat(locale ?? language, options); };
  try { return await body(); } finally { Intl.NumberFormat = NumberFormat; }
}

test("an amount counts as the device writes it, and nothing unclear is sent", () => {
  for (const [language, typed, amount] of [
    ["de-DE", "0,5", "0.5"], ["pt-BR", "0,5", "0.5"], ["vi-VN", "1,234", "1.234"], ["de-DE", "0.5", "0.5"],
    ["de-DE", "12", "12"], ["de-DE", " ,5 ", ".5"], ["en-US", "0.5", "0.5"], ["en-US", "1.234", "1.234"],
    // A phone can offer only a comma while its language is English.
    ["en-US", "0,5", "0.5"], ["en-US", "0,125", "0.125"], ["ar-EG", "0.5", "0.5"],
    // One thousand, or a little more than one?
    ["de-DE", "1.234", ""], ["en-US", "1,234", ""], ["en-US", "12,500", ""],
    ["de-DE", "1,234.5", ""], ["en-US", "1,234.5", ""], ["de-DE", "1.234,5", ""], ["fr-FR", "1 234,5", ""], ["de-CH", "1’234", ""],
    ["en-US", "", ""], ["en-US", ".", ""], ["en-US", "-1", ""], ["en-US", "1e3", ""], ["en-US", "0x10", ""],
  ]) assert.equal(typedAmount(typed, language), amount, `${language}: ${typed}`);
  assert.equal(amountHint("de-DE"), "Write the amount like 0,5.");
  assert.equal(amountHint("en-US"), "Write the amount like 0.5.");
});

test("balances have the form of the device", async () => {
  await onDevice("de-DE", () => {
    assert.equal(formatAmount(1234.5), "1.234,5");
    assert.equal(formatMoney(12.5, "usd", {}), "12,50\u00a0$");
  });
  await onDevice("en-US", () => {
    assert.equal(formatAmount(1234.5), "1,234.5");
    assert.equal(formatMoney(12.5, "usd", {}), "$12.50");
  });
});

test("Send on a German device asks Home for the amount that was typed", async () => {
  const { createWalletSendFlow } = await import("../capsules/wallet/browser/wallet-send-flow.js");
  class Element {
    children = []; dataset = {}; textContent = ""; isConnected = true;
    append(...nodes) { this.children.push(...nodes); }
    addEventListener(_name, listener) { this.submit = listener; }
  }
  const make = (_tag, text = "") => Object.assign(new Element(), { textContent: text });
  const to = "0x2222222222222222222222222222222222222222";
  const account = { name: "Main", account_id: "a", chain_namespace: "eip155:20", signing_available: true, assets: [{ symbol: "ELA", amount: 1234 }] };
  let typed, form;
  const asked = [], said = [], modals = [];
  globalThis.document = { createElement: () => (form = make("form")) };
  globalThis.FormData = class { get(name) { return { amount: typed, to }[name]; } };
  const flow = createWalletSendFlow({ METHOD_LABELS: {}, buildViewAccounts: () => [account], formatAmount, readText: (text) => String(text).trim(),
    fetchJson: async (_path, options) => { asked.push(JSON.parse(options.body).amount); throw new Error("stop here"); },
    flowRow: (title, _text, run) => Object.assign(make("button", title), { run }), flowStaticRow: make, isPasskeyManagedAccount: () => true,
    modalButton: (text) => make("button", text), openFlowModal: (_title, _subtitle, rows) => modals.push(rows),
    selectedOrDefaultAccount: () => account, shellHeaders: (headers) => headers, showStatus: (text) => said.push(text), textNode: make, validateAddress: () => true });
  await onDevice("de-DE", async () => {
    flow.openSendFlow();
    const [asset] = modals.at(-1);
    assert.equal(asset.textContent, "1.234 ELA");
    asset.run();
    for (typed of ["1,234.5", "0,5"]) {
      form.submit({ preventDefault() {} });
      await new Promise((resolve) => setImmediate(resolve));
    }
  });
  assert.deepEqual(said, ["Write the amount like 0,5."]);
  assert.deepEqual(asked, ["0.5"]);
});
