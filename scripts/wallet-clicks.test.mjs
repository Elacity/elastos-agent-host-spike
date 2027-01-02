// How many presses each way through Wallet takes. The pages are the real ones in
// a real browser; what Home, the chain and another wallet answer is invented. A
// passkey counts as one press, typing does not count.
import assert from "node:assert/strict";
import test from "node:test";
import { fixture as homeQuestion } from "./lib/wallet-home-question-fixture.mjs";
import { runtimeView } from "./lib/wallet-runtime-browser.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

const HASH = `0x${"ab".repeat(32)}`, SENT = `0x${"cd".repeat(32)}`;
const address = `0x${"1".repeat(40)}`, to = `0x${"2".repeat(40)}`;
const transaction = { chain_id: 20, from: address, to, value: "0xde0b6b3a7640000", data: "0x", nonce: "0x7", gas_limit: "0x5208", gas_price: "0x3b9aca00" };
const account = { account_id: "managed", chain_namespace: "eip155:20", address, proof_type: "managed_evm", label: "Main" };

/** Opens Wallet, which is the first press, and counts the presses after it. */
async function wallet(t, state) {
  const view = await runtimeView(t, "wallet", state);
  let presses = 1;
  return { ...view, flow: view.frame.locator("#wallet-hero-back"),
    async press(button) { await button.click(); presses += 1; },
    async clicks() {
      return presses + await view.page.evaluate(() => messages.filter(({ type }) => type === "elastos.home.passkey-step-up.request/v1").length);
    } };
}

const FEE = 21000n * 1000000000n, hex = units => `0x${units.toString(16)}`;
/** What Home answers to a payment of ELA: the payment with its fee, or how much the address has too little for it. */
function prepared(coins, { amount, to }) {
  const [whole, part = ""] = amount.split("."), value = BigInt(whole + part.padEnd(18, "0")), balance = BigInt(coins["esc-mainnet"]);
  const most = balance > FEE ? balance - FEE : 0n;
  return { body: value > most ? { address, short: { balance: hex(balance), highest_fee: hex(FEE), most: hex(most) } }
    : { address, review_hash: HASH, review: { kind: "payment", transaction: { ...transaction, to, value: hex(value) } } } };
}

/** A Home whose one address has these coins, and that prepares and sends one payment. */
function payer(coins, review = input => prepared(coins, input)) {
  return { accounts: [account], answer: (path, input) => {
    if (path === "POST /api/provider/chain/balance") {
      const balance_hex = coins[input.network];
      return { body: balance_hex ? { status: "ok", data: { balance_hex } } : { status: "unavailable" } };
    }
    if (path === "POST /api/apps/wallet/wallet/send/review") return review(input);
    if (path === "POST /api/apps/wallet/wallet/send") return { body: { completion_status: "complete", transaction_hash: SENT } };
    return undefined;
  } };
}

const ONE_COIN = { "esc-mainnet": "0xde0b6b3a7640000", "base-mainnet": "0x0" };

async function openSend(view) {
  await view.frame.locator(".wallet-account .wallet-chip").first().waitFor();
  await view.press(view.frame.getByRole("button", { name: "↗ Send", exact: true }));
}

async function fill(view, amount) {
  await view.flow.getByLabel("Amount").fill(amount);
  await view.flow.getByLabel("To address").fill(to);
  await view.press(view.flow.getByRole("button", { name: "Review", exact: true }));
}

test("L: sending the only coin takes five presses, and nothing asks which coin", async t => {
  const view = await wallet(t, payer(ONE_COIN));
  await openSend(view);
  await view.flow.getByLabel("Amount").waitFor();
  await view.flow.getByText("You have 1 ELA on Elastos Smart Chain.", { exact: true }).waitFor();
  await fill(view, "0.5");
  const send = view.flow.getByRole("button", { name: "Send 0.5 ELA", exact: true });
  await send.waitFor();
  const [names, values] = await Promise.all(["dt", "dd"].map(part => view.flow.locator(`.wallet-review-first ${part}`).allInnerTexts()));
  assert.deepEqual(names.map((name, i) => [name, values[i]]), [["To", to], ["Amount", "0.5 ELA"], ["Fee, never more than", "0.000021 ELA"]]);
  await view.press(send);
  await view.frame.getByRole("heading", { name: "Transaction sent", exact: true }).waitFor();
  const { input } = view.calls.find(({ path }) => path === "/api/apps/wallet/wallet/send");
  assert.deepEqual([input.amount, input.to, input.review_hash], ["0.5", to, HASH], "Home gets what the page showed");
  assert.equal(await view.clicks(), 5, "Wallet, Send, Review, Send 0.5 ELA, passkey");
});

test("the coin is asked for when there are two, and when Home could not read all of them", async t => {
  for (const coins of [{ ...ONE_COIN, "base-mainnet": "0x1" }, { ...ONE_COIN, "base-mainnet": "" }]) {
    const view = await wallet(t, payer(coins));
    await openSend(view);
    await view.flow.getByRole("button", { name: /1 ELA/ }).waitFor();
    assert.equal(await view.flow.getByLabel("Amount").count(), 0);
  }
});

test("N: too much for the fee costs one changed number and one press more", async t => {
  const view = await wallet(t, payer(ONE_COIN));
  await view.page.setViewportSize({ width: 390, height: 420 });
  await openSend(view);
  await fill(view, "1");
  const why = view.flow.getByText("This address has 1 ELA. The fee can be up to 0.000021 ELA, so the most you can send is 0.999979 ELA.", { exact: true });
  await why.waitFor();
  assert.ok(await why.evaluate(node => { const box = node.getBoundingClientRect(); return box.top >= 0 && box.bottom <= innerHeight; }), "it is read at once");
  assert.equal(await view.flow.getByLabel("To address").inputValue(), to, "the address is not typed again");
  const amount = view.flow.getByLabel("Amount");
  assert.equal(await amount.inputValue(), "1");
  await amount.fill("0.999979");
  await view.press(view.flow.getByRole("button", { name: "Review", exact: true }));
  await view.press(view.flow.getByRole("button", { name: "Send 0.999979 ELA", exact: true }));
  await view.frame.getByRole("heading", { name: "Transaction sent", exact: true }).waitFor();
  assert.equal(await view.clicks(), 6, "Wallet, Send, Review, Review, Send, passkey");
});

test("Back and a refusal bring the form back as it was typed", async t => {
  const view = await wallet(t, payer(ONE_COIN, input => input.amount === "2" ? { status: 503, body: "" } : prepared(ONE_COIN, input)));
  const typed = async () => [await view.flow.getByLabel("Amount").inputValue(), await view.flow.getByLabel("To address").inputValue()];
  await openSend(view);
  // As the person wrote it, not as Home reads it.
  await fill(view, "00,5");
  await view.flow.getByRole("button", { name: "Back", exact: true }).click();
  assert.deepEqual(await typed(), ["00,5", to]);
  assert.equal(await view.flow.locator(".wallet-flow-why").count(), 0, "nothing stood in the way");
  await fill(view, "2");
  await view.flow.getByText("Home could not prepare this payment. Try again.", { exact: true }).waitFor();
  assert.deepEqual(await typed(), ["2", to]);
  // Another payment begins empty.
  await view.flow.getByRole("button", { name: "Cancel", exact: true }).click();
  await view.flow.waitFor({ state: "hidden" });
  await openSend(view);
  assert.deepEqual(await typed(), ["", ""]);
});

// Connect of MetaMask and UniSat is proved in wallet-connect-question.test.mjs:
// the sealed Wallet asks, and Home's own question opens in the same browser.

const own = { account_id: "own", chain_namespace: "eip155:8453", address: to, proof_type: "siwe", connector_id: "wallet-metamask", wallet_display_name: "MetaMask", wallet_mark: "metamask" };
const tellWallet = view => view.page.evaluate(() => document.getElementById("app").contentWindow
  .postMessage({ type: "elastos:runtime-events", events: [{ kind: "wallet.accounts.changed", scope: "wallet" }] }, "*"));

test("Wallet says Connected in the row of the new wallet, and moves nothing under a form", async t => {
  const state = { accounts: [account] };
  const view = await wallet(t, state), row = view.frame.getByRole("region", { name: "MetaMask", exact: true });
  await row.getByText("MetaMask or another wallet in this browser", { exact: true }).waitFor();
  const status = view.frame.locator("#wallet-status");
  assert.equal(await status.isVisible(), false, "what was there when Wallet opened has not just arrived");
  // The same address stands on two chains.
  state.accounts.push(own, { ...own, account_id: "own-esc", chain_namespace: "eip155:20" });
  await tellWallet(view);
  await row.getByText("Connected · 1 address", { exact: true }).waitFor();
  await status.filter({ hasText: "Your wallet is connected." }).waitFor();
  await row.locator(".wallet-method-account.is-highlighted").waitFor();
  assert.ok(await row.locator(".wallet-method-account.is-highlighted").evaluate(node => { const box = node.getBoundingClientRect(); return box.top >= 0 && box.bottom <= innerHeight; }));
  // The next one arrives while the person writes a name.
  await status.waitFor({ state: "hidden" });
  await view.frame.locator("[data-wallet-import-recovery-key]").first().click();
  const name = view.frame.locator("#wallet-accounts-back").getByLabel("Name");
  await name.fill("My old address");
  const place = await name.boundingBox();
  state.accounts.push({ ...own, account_id: "phone", address: `0x${"4".repeat(40)}`, connector_id: "wallet-walletconnect", wallet_display_name: "Rainbow" });
  await tellWallet(view);
  await view.frame.getByRole("region", { name: "WalletConnect", exact: true }).getByText("Connected · 1 address", { exact: true }).waitFor({ state: "attached" });
  assert.equal(await name.inputValue(), "My old address");
  assert.deepEqual(await name.boundingBox(), place);
});

test("a new wallet moves nothing under a request that is being read", async t => {
  const now = Math.floor(Date.now() / 1000);
  const state = { accounts: [account, ...[5, 6, 7, 8].map(n => ({ ...account, account_id: `managed-${n}`, address: `0x${String(n).repeat(40)}` }))],
    approvals: [{ request_id: "request:pay", status: "pending", intent: "transaction_intent", proof_type: "managed_evm", capsule_id: "browser",
      requesting_origin: "https://shop.example", reason: "Browser asks you to send a payment on Elastos Smart Chain.", account_id: "managed", address, chain_namespace: "eip155:20",
      created_at: now, expires_at: now + 600, review_hash: HASH, review: { kind: "payment", transaction } }] };
  const view = await wallet(t, state), approve = view.frame.getByRole("button", { name: "Approve", exact: true });
  await view.page.setViewportSize({ width: 480, height: 480 });
  await approve.scrollIntoViewIfNeeded();
  const place = await approve.boundingBox();
  state.accounts.push(own);
  await tellWallet(view);
  const row = view.frame.getByRole("region", { name: "MetaMask", exact: true });
  await row.getByText("Connected · 1 address", { exact: true }).waitFor({ state: "attached" });
  assert.deepEqual(await approve.boundingBox(), place);
  assert.equal(await row.locator(".is-highlighted").count(), 0);
  assert.equal(await view.frame.locator("#wallet-status").isVisible(), false);
});

const PRICED = { stale: false, unavailable: false, prices: { BTC: { usd: 60000 }, ELA: { usd: 2 }, ETH: { usd: 3000 } } };
/** One Home, whose Wallet can be opened again and again: it keeps `view`. */
function keeper(view, coins = ONE_COIN) {
  const { answer } = payer(coins);
  return { accounts: [account], view, answer: (path, input) => path === "GET /api/wallet/prices" ? { body: PRICED } : answer(path, input) };
}
const total = view => view.frame.locator("#wallet-total-balance:not(.is-loading)");

test("dollars come first, and Wallet opens as it was left", async t => {
  const state = keeper(undefined);
  const view = await wallet(t, state);
  await total(view).filter({ hasText: /^\$2\.00$/ }).waitFor();
  await view.press(view.frame.getByRole("button", { name: "Open settings", exact: true }));
  await view.press(view.frame.getByRole("group", { name: "Settings currency" }).getByRole("button", { name: "ELA", exact: true }));
  await total(view).filter({ hasText: /^1 ELA$/ }).waitFor();
  await view.press(view.frame.locator("#wallet-settings-drawer").getByRole("button", { name: "Close settings", exact: true }));
  await view.press(view.frame.getByRole("button", { name: "Hide balances", exact: true }));
  await total(view).filter({ hasText: "••••••" }).waitFor();
  while (!state.view.hidden) await view.page.waitForResponse(/\/api\/apps\/wallet\/view$/);
  assert.deepEqual(state.view, { currency: "ela", hidden: true });
  assert.deepEqual(view.calls.filter(({ path }) => path === "/api/apps/wallet/view").map(({ input }) => input), [{ currency: "ela" }, { hidden: true }],
    "each press says only what it changed");
  // The next time, in the cafe.
  const again = await wallet(t, keeper(state.view));
  await again.frame.locator(".wallet-account .wallet-chip").first().waitFor();
  assert.equal(await again.frame.getByRole("button", { name: "Show balances", exact: true }).count(), 1);
  // No amount stands anywhere: not in the total, not on the card, not in Send.
  await openSend(again);
  await again.flow.getByText("You have •••••• ELA on Elastos Smart Chain.", { exact: true }).waitFor();
  assert.doesNotMatch(await again.frame.locator("body").innerText(), /\d ELA|\$\s?\d|\d ETH/);
  assert.equal(await again.clicks(), 2, "nothing has to be hidden again");
  await again.flow.getByRole("button", { name: "Cancel", exact: true }).click();
  await again.frame.getByRole("button", { name: "Show balances", exact: true }).click();
  await total(again).filter({ hasText: /^1 ELA$/ }).waitFor();
});

test("a choice that Home cannot read hides the amounts, and one it cannot keep says so", async t => {
  const view = await wallet(t, keeper(null));
  await view.frame.locator(".wallet-account .wallet-chip").first().waitFor();
  assert.equal(await total(view).textContent(), "••••••");
  const state = keeper(undefined), { answer } = state;
  state.answer = (path, input) => path === "POST /api/apps/wallet/view" ? { status: 503, body: "" } : answer(path, input);
  const refused = await wallet(t, state);
  await refused.frame.locator(".wallet-account .wallet-chip").first().waitFor();
  await refused.frame.getByRole("button", { name: "Hide balances", exact: true }).click();
  await refused.frame.locator("#wallet-status").getByText("Home could not keep this choice. It lasts until you close Wallet.", { exact: true }).waitFor();
  assert.equal(await total(refused).textContent(), "••••••", "it holds for now");
});

test("a press before Home has answered is newer than the answer", async t => {
  const release = Promise.withResolvers(), state = keeper({ currency: "ela", hidden: false }), { answer } = state;
  state.answer = async (path, input) => { if (path === "GET /api/apps/wallet/wallet/summary") await release.promise; return answer(path, input); };
  const view = await wallet(t, state);
  await view.frame.getByRole("button", { name: "Hide balances", exact: true }).click();
  release.resolve();
  await view.frame.locator(".wallet-account .wallet-chip").first().waitFor();
  assert.equal(await total(view).textContent(), "••••••");
  // What was not pressed is as Home kept it.
  assert.equal(await view.frame.locator("[data-wallet-currency].is-active").getAttribute("data-wallet-currency"), "ela");
});

test("an open Wallet follows what was chosen in another window, but not an answer older than its own press", async t => {
  const state = keeper(undefined), first = await wallet(t, state), second = await wallet(t, state);
  for (const view of [first, second]) await total(view).filter({ hasText: /^\$2\.00$/ }).waitFor();
  const saved = (view, press) => Promise.all([view.page.waitForResponse(/\/api\/apps\/wallet\/view$/), press.click()]);
  await saved(second, second.frame.getByRole("button", { name: "Hide balances", exact: true }));
  await tellWallet(first);
  await total(first).filter({ hasText: "••••••" }).waitFor();
  // Home's answer is on its way, and still says that amounts are hidden.
  const { answer } = state, asked = Promise.withResolvers(), release = Promise.withResolvers();
  state.answer = async (path, input) => {
    if (path !== "GET /api/apps/wallet/wallet/summary") return answer(path, input);
    const body = structuredClone({ view: state.view, wallet_accounts: { available: true, accounts: [...state.accounts, own], default_accounts: [] },
      wallet_approvals: { available: true, pending_count: 0, approval_requests: [] }, approval_methods: {} });
    asked.resolve();
    await release.promise;
    return { body };
  };
  await tellWallet(first);
  await asked.promise;
  await saved(first, first.frame.getByRole("button", { name: "Show balances", exact: true }));
  release.resolve();
  await first.frame.getByRole("region", { name: "MetaMask", exact: true }).getByText("Connected · 1 address", { exact: true }).waitFor();
  await total(first).filter({ hasText: /\d/ }).waitFor();
  assert.equal(await first.frame.getByRole("button", { name: "Hide balances", exact: true }).count(), 1);
  // A look that failed changes nothing that is known.
  state.view = null;
  state.accounts.push(own, { ...own, account_id: "second", address: `0x${"4".repeat(40)}` });
  state.answer = answer;
  await tellWallet(first);
  await first.frame.getByRole("region", { name: "MetaMask", exact: true }).getByText("Connected · 2 addresses", { exact: true }).waitFor();
  assert.equal(await first.frame.getByRole("button", { name: "Hide balances", exact: true }).count(), 1);
});

test("a few coins are not shown as nothing", async t => {
  const view = await wallet(t, keeper(undefined, { "esc-mainnet": "0x2386f26fc10", "base-mainnet": "0x0" }));
  await total(view).filter({ hasText: /^< \$0\.01$/ }).waitFor();
});

for (const [kind, first, second] of [["metamask", "eth_requestAccounts", "personal_sign"], ["unisat", "requestAccounts", "signMessage"]]) {
  test(`B: a no to ${kind} is named after the question, and a failure sends nobody to Activity`, async t => {
    const browser = await requireProductSmokePlaywright().chromium.launch({ ...productSmokeLaunchOptions(), headless: true });
    t.after(() => browser.close());
    for (const [method, says] of [[first, "Your wallet declined to connect."], [second, "Your wallet said no. Nothing was signed."]]) {
      const f = await homeQuestion(browser, kind);
      try {
        await f.top.evaluate(method => Object.defineProperty(testState, "mode", { configurable: true,
          get: () => testState.calls.at(-1)?.method === method ? "decline" : "approve" }), method);
        await f.press();
        await f.retry();
        assert.equal(await f.status.textContent(), says);
        assert.equal(await f.top.evaluate(() => testState.receipts.length), 0);
      } finally { await f.close(); }
    }
    const failed = await homeQuestion(browser, kind);
    try {
      await failed.top.evaluate(() => { window.runtimeFetch = async () => { throw Error("Create a Home wallet first."); }; });
      await failed.press();
      await failed.retry();
      assert.doesNotMatch(await failed.top.locator("dialog.home-question").innerText(), /Activity/, "Activity shows no connections");
    } finally { await failed.close(); }
  });
}
