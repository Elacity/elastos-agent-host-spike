// Wallet reads and shows amounts as the person's device writes numbers.
import assert from "node:assert/strict";
import test from "node:test";
import { amountHint, coinAmounts, formatAmount, formatMoney, groupName, typedAmount, unitsToNumber } from "../capsules/wallet/browser/wallet-format.js";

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

test("a balance that is not nothing is never shown as 0", async () => {
  const shown = units => formatAmount(unitsToNumber(units, 18));
  await onDevice("en-US", () => {
    for (const [units, says] of [[0n, "0"], [1n, "less than 0.000001"], [499_999_999_999n, "less than 0.000001"], [999_999_999_999n, "less than 0.000001"],
      [10n ** 12n, "0.000001"], [10n ** 18n, "1"], [10n ** 18n + 1n, "1"]]) assert.equal(shown(units), says, `${units}`);
    assert.equal(formatAmount(0.00004, 4), "less than 0.0001");
  });
  await onDevice("de-DE", () => assert.equal(shown(1n), "less than 0,000001"));
});

test("coin totals count exact units before rounding for display", async () => {
  await onDevice("en-US", () => {
    const ela = rawValue => ({ symbol: "ELA", decimals: 18, rawValue, amount: unitsToNumber(rawValue, 18) });
    const parts = [10_000_000_000n, 960_000_000_000n, 30_000_000_000n].map(ela);
    assert.equal(coinAmounts(parts), "0.000001 ELA");
    assert.equal(coinAmounts([...parts, { symbol: "BTC", decimals: 8, rawValue: 1n }]), "0.000001 ELA + less than 0.000001 BTC");
    assert.equal(coinAmounts([ela(999_999_999_999n)]), "less than 0.000001 ELA");
    assert.equal(coinAmounts([ela(10n ** 18n), ela(1n)]), "about 1 ELA");
  });
});

test("an address on two chains has one name, whichever is the default", () => {
  const record = (chain_namespace, label) => ({ chain_namespace, label, proof_type: "managed_evm" });
  const esc = record("eip155:20", "ELA Wallet"), base = record("eip155:8453", "Spending");
  for (const records of [[esc, base], [base, esc]]) assert.equal(groupName(records, 0), "ELA Wallet");
  // A name of the person's own is the name, on whichever chain it stands.
  for (const records of [[esc, record("eip155:8453", "Rent")], [record("eip155:20", "Rent"), base], [base, record("eip155:20", "Rent")]])
    assert.equal(groupName(records, 0), "Rent");
  assert.equal(groupName([base], 0), "Spending");
  assert.equal(groupName([record("eip155:8453", ""), record("eip155:20", "")], 0), "ELA Wallet");
});

test("Send on a German device asks Home for the amount that was typed", async () => {
  const { createWalletSendFlow } = await import("../capsules/wallet/browser/wallet-send-flow.js");
  class Element {
    children = []; dataset = {}; textContent = ""; isConnected = true; elements = { amount: {}, to: {} };
    append(...nodes) { this.children.push(...nodes); }
    addEventListener(_name, listener) { this.submit = listener; }
  }
  const make = (_tag, text = "") => Object.assign(new Element(), { textContent: text });
  const to = "0x2222222222222222222222222222222222222222";
  const account = { name: "Main", account_id: "a", chain_namespace: "eip155:20", signing_available: true, assets: [{ symbol: "ELA", amount: 1234 }, { symbol: "ETH", amount: 1 }] };
  let typed, form;
  const asked = [], said = [], modals = [];
  globalThis.document = { createElement: () => (form = make("form")) };
  globalThis.FormData = class { get(name) { return { amount: typed, to }[name]; } };
  const flow = createWalletSendFlow({ METHOD_LABELS: {}, buildViewAccounts: () => [account], formatAmount, readText: (text) => String(text).trim(),
    fetchJson: async (_path, options) => { asked.push(JSON.parse(options.body).amount); throw new Error("stop here"); },
    flowRow: (title, _text, run) => Object.assign(make("button", title), { run }), flowStaticRow: make, isPasskeyManagedAccount: () => true,
    modalButton: (text) => make("button", text), openFlowModal: (_title, _subtitle, rows) => modals.push(rows),
    selectedOrDefaultAccount: () => account, shellHeaders: (headers) => headers, shortAddress: String, showStatus: (text) => { if (text) said.push(text); }, textNode: make, validateAddress: () => true });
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

test("Wallet reads and shows the same decimal sign in Home's language", async (t) => {
  const { relativeTime } = await import("../capsules/wallet/browser/wallet-format.js");
  const before = elastosWords.language();
  t.after(() => elastosWords.set(before));
  await onDevice("en-US", () => {
    elastosWords.set("de");
    assert.equal(formatAmount(1234.5), "1.234,5");
    assert.equal(formatMoney(12.5, "usd", {}), "12,50\u00a0$");
    assert.equal(typedAmount("1,234"), "1.234");
    assert.equal(typedAmount("1.234"), "");
    assert.match(amountHint(), /0,5/);
    assert.equal(relativeTime(Date.now() / 1000 - 3 * 86400), "vor 3 Tagen");
    assert.equal(relativeTime(Date.now() / 1000 + 330), "in 5 Minuten");
  });
});
