// How many presses each way through Wallet takes. The pages are the real ones in
// a real browser; what Home, the chain and another wallet answer is invented. A
// passkey counts as one press, typing does not count.
import assert from "node:assert/strict";
import test from "node:test";
import { startHome } from "./lib/home-questions-fixture.mjs";
import { pressSeen } from "./lib/home-pages-fixture.mjs";
import { fixture as extensionWindow } from "./lib/wallet-extension-window-fixture.mjs";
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

/** What Wallet asked Home to open. */
const opened = view => view.page.evaluate(() => messages.filter(({ type }) => type === "home:open-target")
  .map(({ target, query = null }) => ({ target, query })));

// The two questions that another wallet asks in its own window.
const ASKED = ["eth_requestAccounts", "wallet_requestPermissions", "personal_sign", "requestAccounts", "signMessage"];
for (const [kind, target, name] of [["metamask", "wallet-metamask", "MetaMask"], ["unisat", "wallet-unisat", "UniSat"]]) {
  test(`B: Connect for ${name} is pressed once, and the next question is the wallet's own`, async t => {
    const view = await wallet(t, { accounts: [account] });
    await view.press(view.frame.getByRole("region", { name, exact: true }).getByRole("button", { name: "Connect", exact: true }));
    assert.deepEqual(await opened(view), [{ target, query: { start: "1" } }]);
    const browser = await requireProductSmokePlaywright().chromium.launch({ ...productSmokeLaunchOptions(), headless: true });
    t.after(() => browser.close());
    const f = await extensionWindow(browser, kind);
    try {
      await f.top.evaluate(() => startFromWallet());
      await f.state("linked");
      // Nothing is left to press here: Home is asked to close the window.
      await f.top.waitForFunction(() => testState.closed === true);
      const asked = await f.top.evaluate(names => testState.calls.map(({ method }) => method).filter(method => names.includes(method)), ASKED);
      assert.equal(asked.length, 2, `the address, then the proof: ${asked}`);
      assert.equal(await view.clicks() + asked.length, 4, "Wallet, Connect, and two in the other wallet");
      // The same press in Wallet once more adds an address: this window knows what Wallet has.
      await f.top.evaluate(([a, b]) => { testState.permitted = [a, b]; startFromWallet(); }, [kind === "metamask" ? address : null, to].filter(Boolean));
      await f.top.waitForFunction(() => testState.effects.length === 2);
      assert.deepEqual(await f.top.evaluate(() => testState.effects[1].action.known?.length), 1);
    } finally { await f.close(); }
  });
}

test("a window that opened in any other way waits, and one with a request keeps it", async t => {
  const browser = await requireProductSmokePlaywright().chromium.launch({ ...productSmokeLaunchOptions(), headless: true });
  t.after(() => browser.close());
  const quiet = await extensionWindow(browser, "metamask");
  try {
    await quiet.state("ready");
    assert.deepEqual(await quiet.top.evaluate(() => [testState.effects.length, testState.calls.length]), [0, 0]);
    // Two presses in Wallet are one attempt.
    await quiet.top.evaluate(() => { testState.mode = "pending"; startFromWallet(); startFromWallet(); });
    await quiet.state("extension-wait");
    assert.equal(await quiet.top.evaluate(() => testState.effects.length), 1);
    // After Cancel, the same press in Wallet tries again.
    await quiet.action("stop-waiting").click();
    await quiet.state("extension-cancelled");
    await quiet.top.evaluate(() => startFromWallet());
    await quiet.state("extension-wait");
    assert.equal(await quiet.top.evaluate(() => testState.effects.length), 2);
  } finally { await quiet.close(); }
  const asked = await extensionWindow(browser, "metamask", { saved: true, requests: true });
  try {
    await asked.state("request-waiting");
    const reads = await asked.frame.evaluate(() => __windowReadsFinished);
    await asked.top.evaluate(() => startFromWallet());
    await asked.frame.waitForFunction(count => __windowReadsFinished > count, reads);
    await asked.state("request-waiting");
    assert.equal(await asked.top.evaluate(() => testState.effects.length), 0, "a request is never answered by it");
  } finally { await asked.close(); }
});

test("a press in the window is newer than one in Wallet, and without Home's lists nothing begins", async t => {
  const browser = await requireProductSmokePlaywright().chromium.launch({ ...productSmokeLaunchOptions(), headless: true });
  t.after(() => browser.close());
  for (const kind of ["metamask", "unisat"]) {
    const f = await extensionWindow(browser, kind), lists = `**/api/apps/wallet-${kind}/wallet/approvals`;
    const effects = () => f.top.evaluate(() => testState.effects.length);
    try {
      await f.state("ready");
      await f.top.evaluate(() => { testState.mode = "pending"; });
      const asked = Promise.withResolvers(), answer = Promise.withResolvers();
      await f.top.route(lists, async route => { asked.resolve(); await answer.promise; await route.fallback(); });
      await f.top.evaluate(() => startFromWallet());
      await asked.promise;
      await f.action("connect").click();
      await f.state("extension-wait");
      await f.action("stop-waiting").click();
      await f.state("extension-cancelled");
      const reads = await f.frame.evaluate(() => window.__windowReadsFinished || 0);
      answer.resolve();
      await f.frame.waitForFunction(count => (window.__windowReadsFinished || 0) > count, reads);
      await f.frame.evaluate(() => new Promise(done => setTimeout(done, 0)));
      assert.equal(await effects(), 1, "Cancel is the last word");
      await f.state("extension-cancelled");
      // Home answers, and does not know its requests.
      await f.top.unroute(lists);
      await f.top.route(lists, route => route.fulfill({ json: { available: false, approval_requests: [] } }));
      await f.top.evaluate(() => startFromWallet());
      await f.state("wallet-unavailable");
      assert.equal(await effects(), 1);
      await f.top.unroute(lists);
      await f.action("refresh-status").click();
      await f.state("ready");
      // After one more attempt that ended, the request that came meanwhile is shown.
      await f.action("connect").click();
      await f.state("extension-wait");
      await f.action("stop-waiting").click();
      await f.state("extension-cancelled");
      await f.top.evaluate(kind => {
        testState.requests = [{ request_id: "approval-1", status: "pending", intent: kind === "metamask" ? "browser_personal_sign" : "bitcoin_bip322_proof",
          proof_type: kind === "metamask" ? "siwe" : "bip322_simple", capsule_id: "browser", reason: "Test signing", requesting_origin: "https://shop.example.com",
          connector_id: `wallet-${kind}`, address: testState.address, chain_namespace: kind === "metamask" ? "eip155:1" : "bip122:000000000019d6689c085ae165831e93",
          expires_at: Math.floor(Date.now() / 1000) + 300 }];
        startFromWallet();
      }, kind);
      await f.state("request-waiting");
      assert.equal(await effects(), 2);
    } finally { await f.close(); }
  }
});

test("a connected window stays while a request waits in it, and after a wallet that Wallet has already", async t => {
  const browser = await requireProductSmokePlaywright().chromium.launch({ ...productSmokeLaunchOptions(), headless: true });
  t.after(() => browser.close());
  const f = await extensionWindow(browser, "metamask");
  try {
    await f.state("ready");
    await f.top.evaluate(() => { testState.mode = "pending"; });
    await f.action("connect").click();
    await f.top.waitForFunction(() => testState.pending.length === 1);
    // A site asks for a signature while the wallet is being connected.
    await f.top.evaluate(() => {
      testState.requests = [{ request_id: "approval-1", status: "pending", intent: "browser_personal_sign", proof_type: "siwe", capsule_id: "browser",
        reason: "Test signing", requesting_origin: "https://shop.example.com", connector_id: "wallet-metamask", address: testState.address,
        chain_namespace: "eip155:1", expires_at: Math.floor(Date.now() / 1000) + 300 }];
      testState.mode = "approve";
      for (const { resolve, result } of testState.pending.splice(0)) resolve(result);
    });
    await f.state("request-waiting");
    assert.equal(await f.top.evaluate(() => testState.receipts.length), 1, "it is connected");
    assert.equal(await f.top.evaluate(() => testState.closed), undefined);
  } finally { await f.close(); }
  const again = await extensionWindow(browser, "metamask", { saved: true });
  try {
    await again.state("linked");
    await again.action("add-account").click();
    await again.frame.locator('main[data-extension-feedback="already-connected"]').waitFor();
    assert.equal(await again.top.evaluate(() => testState.closed), undefined, "what the person has to do is read there");
  } finally { await again.close(); }
});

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

/** What Wallet reads from a Home with one address. `allowed`: the addresses that the owner lets it look up. */
function walletHome(home, { allowed = new Set(), approvals = [] } = {}) {
  const NEEDS = [{ host: "esc.example", purpose: "balances", network: "esc-mainnet" }, { host: "base.example", purpose: "balances", network: "base-mainnet" },
    { host: "prices.example", purpose: "prices" }];
  home.allowed = allowed;
  home.answer = async (what, input, by) => {
    await home.held?.(what);
    if (what.startsWith("GET /api/apps/wallet/")) assert.equal(by, "wallet");
    if (what === "GET /api/apps/wallet/wallet/summary") return { body: { view: { currency: "usd", hidden: false }, wallet_accounts: { available: true, accounts: [{ linked_at: 1, signing_available: true,
      signing_status: "managed_key_available", ...account }], default_accounts: [] },
      wallet_approvals: { available: true, pending_count: approvals.length, approval_requests: approvals }, approval_methods: {} } };
    if (what === "GET /api/apps/wallet/wallet/inventory") return { body: { schema: "elastos.wallet.inventory/v1", principal_id: "fixture", entries: [] } };
    if (what === "GET /api/apps/wallet/web-access") return { body: { needs: NEEDS.filter(({ host }) => !allowed.has(host)), can_allow: true } };
    if (what === "POST /api/apps/wallet/web-access") {
      const proof = home.stepUps.find(({ token }) => token === input.step_up_token);
      if (proof?.by !== "wallet" || JSON.stringify(proof.request) !== JSON.stringify({ hosts: input.hosts })) return { status: 403, body: {} };
      input.hosts.forEach(host => allowed.add(host));
      return { body: { allowed: input.hosts } };
    }
    if (what === "GET /api/wallet/prices") return { body: allowed.has("prices.example") ? { stale: false, prices: { BTC: { usd: 60000 }, ELA: { usd: 2 }, ETH: { usd: 3000 } } }
      : { prices: {}, stale: true, unavailable: true } };
    if (what === "POST /api/provider/chain/balance") {
      const { host } = NEEDS.find(({ network }) => network === input.network);
      return { body: allowed.has(host) ? { status: "ok", data: { balance_hex: ONE_COIN[input.network] } } : { status: "error", code: "carrier_www_unavailable", message: "no" } };
    }
    return undefined;
  };
}

for (const phone of [false, true]) {
  test(`A: seeing one's money takes three presses on the real desktop, on a ${phone ? "phone" : "computer"}`, async t => {
    const home = await startHome(t);
    walletHome(home);
    const at = await home.visit({ phone });
    const page = await at.open("wallet"), question = page.locator("#wallet-web-access"), box = at.page.locator("#home-web-access");
    // Home prepares its passkey question: until then the box can be read at leisure.
    const read = Promise.withResolvers();
    home.held = what => what === "POST /api/auth/passkey-step-up/begin" ? read.promise : undefined;
    await question.getByText("See when money arrives", { exact: true }).waitFor();
    await pressSeen(question.getByRole("button", { name: "Turn on", exact: true }));
    await box.waitFor();
    assert.deepEqual(await box.locator("li").allInnerTexts(), ["esc.example", "base.example", "prices.example"], "Home names exactly what the passkey signs");
    assert.deepEqual(await box.getByRole("button").allInnerTexts(), ["Cancel"], "nothing asks a second time");
    assert.equal(home.allowed.size, 0);
    read.resolve();
    await box.waitFor({ state: "hidden" });
    await page.locator("#wallet-total-balance:not(.is-loading)").filter({ hasText: /\d/ }).waitFor();
    assert.equal(await question.isVisible(), false);
    assert.equal(2 + await at.page.evaluate(() => passkeyAsked), 3, "Wallet, Turn on, passkey");
    at.noErrors();
  });
}

test("A: Cancel beside the passkey allows nothing, and the question stays", async t => {
  const home = await startHome(t);
  walletHome(home);
  const at = await home.visit();
  const page = await at.open("wallet"), box = at.page.locator("#home-web-access");
  const read = Promise.withResolvers();
  home.held = what => what === "POST /api/auth/passkey-step-up/begin" ? read.promise : undefined;
  const on = page.locator("#wallet-web-access").getByRole("button", { name: "Turn on", exact: true });
  await pressSeen(on);
  await pressSeen(box.getByRole("button", { name: "Cancel", exact: true }));
  await box.waitFor({ state: "hidden" });
  read.resolve();
  await page.locator("#wallet-status").filter({ hasText: "Nothing was changed. Confirm with an owner's passkey to allow this." }).waitFor();
  assert.equal(await on.isEnabled(), true);
  assert.equal(home.allowed.size, 0);
  assert.equal(home.calls.some(({ path, input }) => path === "/api/apps/wallet/web-access" && input), false);
  assert.equal(await at.page.evaluate(() => window.passkeyAsked), undefined);
  at.noErrors();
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

test("C: a site's question names who and what in the notice, in Inbox and in Activity, and takes four presses", async t => {
  const home = await startHome(t), site = "https://shop.example:8443", at_ = Math.floor(Date.now() / 1000);
  const approvals = [];
  walletHome(home, { allowed: new Set(["esc.example", "base.example", "prices.example"]), approvals });
  const { answer } = home;
  home.answer = async (what, input, by) => {
    if (what === "POST /api/apps/wallet/wallet/managed-approvals/request%3Asite/approve") {
      const proof = home.stepUps.find(({ token }) => token === input.step_up_token);
      assert.deepEqual([by, proof?.operation, proof?.request.request_id], ["wallet", "wallet.approve", "request:site"]);
      Object.assign(approvals[0], { status: "completed", completed_at: at_ });
      home.entries = [];
      home.changed();
      return { body: {} };
    }
    return answer(what, input, by);
  };
  const at = await home.visit();
  await at.open("browser");
  await at.windowOf("browser").locator("iframe.window-frame[src]").waitFor();
  // As Home answers it: the request for Wallet, and the entry with the site for Inbox alone.
  approvals.push({ request_id: "request:site", status: "pending", intent: "browser_account_access", proof_type: "managed_evm", capsule_id: "browser",
    requesting_app_name: "Browser", requesting_origin: site, reason: `Browser origin ${site} requests access on Runtime-supported EVM networks: eip155:20, eip155:8453`,
    account_id: account.account_id, address, chain_namespace: "eip155:20", created_at: at_, expires_at: at_ + 600, review_hash: HASH,
    review: { kind: "account_access", address, requested_chain_namespace: "eip155:20", chain_namespaces: ["eip155:20", "eip155:8453"], grant_expires_at: at_ + 86400 } });
  home.entries = [{ id: "wallet-approval-request:request:site", source_app: "browser", kind: "wallet_approval_request", severity: "attention", read: false, created_at: at_,
    title: "Share your wallet address with this site", body: "A site in Browser asks to see your wallet address.", asks: "address", requesting_origin: site,
    action_ref: { app: "wallet", action_id: "wallet-review-request:request:site" } }];
  await at.refresh();
  const notice = at.desktop.locator("#home-notification-toast");
  await notice.getByText("A site in Browser asks", { exact: true }).waitFor();
  await notice.getByText("To see your wallet address. It waits for your answer in Inbox.", { exact: true }).waitFor();
  let presses = 0;
  const press = async button => { await pressSeen(button); presses += 1; };
  await press(notice.getByRole("button", { name: "Review", exact: true }));
  const inbox = at.desktop.frameLocator("#inbox-rail-frame");
  await inbox.getByText("A site in Browser asks to see your wallet address.", { exact: true }).waitFor();
  await inbox.getByText(site, { exact: true }).waitFor();
  await press(inbox.getByRole("button", { name: "Review in Wallet", exact: true }));
  const page = at.desktop.frameLocator('.window[data-target="wallet"] iframe.window-frame');
  await press(page.getByRole("button", { name: "Allow", exact: true }));
  // Wallet leads back to the site by itself.
  await at.desktop.locator('.window[data-target="browser"].window-active').waitFor();
  assert.equal(presses + await at.page.evaluate(() => passkeyAsked), 4, "Review, Review in Wallet, Allow, passkey");
  await at.windowOf("wallet").locator("iframe.window-frame").waitFor();
  const row = page.locator("#wallet-activity .wallet-activity-row");
  await row.locator("strong").filter({ hasText: "Browser · Approved address sharing request" }).waitFor({ state: "attached" });
  assert.equal(await row.locator("p").textContent(), site);
  assert.doesNotMatch(await row.textContent(), /eip155|Runtime|EVM/);
  at.noErrors();
});

for (const [kind, first, second] of [["metamask", "eth_requestAccounts", "personal_sign"], ["unisat", "requestAccounts", "signMessage"]]) {
  test(`B: a no to ${kind} is named after the question, and a failure sends nobody to Activity`, async t => {
    const browser = await requireProductSmokePlaywright().chromium.launch({ ...productSmokeLaunchOptions(), headless: true });
    t.after(() => browser.close());
    for (const [method, state, says] of [[first, "connection-declined", "Connection declined."], [second, "link-declined", "Account confirmation declined."]]) {
      const f = await extensionWindow(browser, kind);
      try {
        await f.top.evaluate(method => Object.defineProperty(testState, "mode", { configurable: true,
          get: () => testState.calls.at(-1)?.method === method ? "decline" : "approve" }), method);
        await f.top.evaluate(() => startFromWallet());
        await f.state(state);
        await f.frame.getByText(says, { exact: true }).waitFor();
        assert.deepEqual(await f.top.evaluate(() => [testState.receipts.length, testState.closed]), [0, undefined]);
      } finally { await f.close(); }
    }
    const failed = await extensionWindow(browser, kind, { noHomeWallet: true });
    try {
      await failed.top.evaluate(() => startFromWallet());
      await failed.state("link-error");
      assert.doesNotMatch(await failed.frame.locator("main").innerText(), /Activity/, "Activity shows no connections");
      assert.ok(await failed.frame.locator('main button:not([data-action="close-window"]):not(:disabled)').count() > 0, "there is a way to try again");
    } finally { await failed.close(); }
  });
}
