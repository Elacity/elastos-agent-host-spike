import test from "node:test";
import assert from "node:assert/strict";
import { runtimeView } from "./lib/wallet-runtime-browser.mjs";

// What Wallet says about addresses and balances, in the real page: only what
// Home could read, and never a "nothing" for something it could not read.
const address = `0x${"1".repeat(40)}`;
const account = { account_id: "managed", chain_namespace: "eip155:20", address, proof_type: "managed_evm", label: "Main" };
const UNREAD = "Wallet is not running. Your addresses are not lost.";
const refresh = view => view.page.evaluate(() => document.getElementById("app").contentWindow
  .postMessage({ type: "elastos:runtime-events", events: [{ kind: "wallet.changed", scope: "wallet" }] }, "*"));

test("a Wallet that cannot read its addresses never says that there are none", async t => {
  const unread = { body: { wallet_accounts: { available: false, linked_count: 0, accounts: [], default_accounts: [] },
    wallet_approvals: { available: false, pending_count: 0, approval_requests: [] }, approval_methods: {} } };
  const state = { accounts: [account], balance: true, down: true, person: "alex" };
  state.answer = path => path === "GET /api/apps/wallet/wallet/inventory" ? { body: { schema: "elastos.wallet.inventory/v1", principal_id: state.person, entries: [] } }
    : state.down && path === "GET /api/apps/wallet/wallet/summary" ? unread : undefined;
  const view = await runtimeView(t, "wallet", state);
  const { frame } = view, says = frame.locator("#wallet-balance-state");
  const create = frame.locator("[data-wallet-create-account]:visible, [data-wallet-import-recovery-key]:visible, #wallet-get-started:visible");

  // Opened while the helper is down.
  await says.filter({ hasText: UNREAD }).waitFor();
  assert.equal(await frame.locator("#wallet-accounts").textContent(), UNREAD);
  assert.equal(await frame.locator("#wallet-account-state").textContent(), "");
  assert.equal(await create.count(), 0);
  assert.doesNotMatch(await frame.locator("body").innerText(), /no wallet yet|0 addresses/);

  // It runs again, and then stops while the page is open.
  state.down = false;
  await refresh(view);
  await frame.locator(".wallet-account .wallet-chip").first().waitFor();
  assert.notEqual(await says.textContent(), UNREAD);
  assert.equal(await frame.locator("[data-wallet-create-account]:visible").count(), 1);
  state.down = true;
  await refresh(view);
  await says.filter({ hasText: UNREAD }).waitFor();
  assert.equal(await frame.locator(".wallet-account").count(), 1, "the last list stays");
  assert.equal(await create.count(), 0);
  assert.equal(await frame.getByRole("button", { name: "↙ Receive", exact: true }).isEnabled(), true);
  assert.equal(await frame.getByRole("button", { name: "↗ Send", exact: true }).isEnabled(), false);

  // Another person never sees the list that was kept.
  state.person = "sam";
  await refresh(view);
  await frame.locator(".wallet-account").waitFor({ state: "detached" });
  assert.equal(await frame.locator("#wallet-accounts").textContent(), UNREAD);
});

test("a request opened while Wallet cannot read its requests is not called gone", async t => {
  const state = { accounts: [account], balance: true, approvals: [{ request_id: "r1", status: "completed", intent: "auth_challenge",
    account_id: account.account_id, chain_namespace: account.chain_namespace, address, proof_type: account.proof_type, created_at: 1_780_000_000, completed_at: 1_780_000_001 }] };
  const view = await runtimeView(t, "wallet", state);
  // Home's desktop stands between Home and a Wallet window, and asks it to open a request.
  await view.page.route("https://runtime.test/desktop", route => route.fulfill({ contentType: "text/html", body: "<!doctype html>" }));
  const desktop = view.page.frames()[1], src = desktop.url();
  await desktop.goto("https://runtime.test/desktop");
  await desktop.evaluate(src => new Promise(done => {
    const wallet = document.createElement("iframe");
    wallet.sandbox = "allow-scripts allow-forms";
    wallet.style = "width:1000px;height:640px";
    let nonce = "", sequence = 0, answered;
    addEventListener("message", ({ source, data }) => {
      if (source !== wallet.contentWindow) return;
      if (data.type === "home:app-ready") { nonce = data.documentNonce; done(); }
      if (data.type === "elastos.wallet.window.result/v1") answered(data.ok);
    });
    window.review = id => new Promise(result => {
      answered = result;
      wallet.contentWindow.postMessage({ type: "elastos:wallet-chrome-command", cmd: "review-request", homeToken: "fixture-token", documentNonce: nonce,
        requestId: `ask-${++sequence}`, sequence, expiresAt: Date.now() + 10000, query: { wallet_request: id } }, "*");
    });
    wallet.src = src;
    document.body.append(wallet);
  }), src);
  const frame = desktop.frameLocator("iframe"), rows = frame.locator("#wallet-activity .wallet-activity-row");
  await rows.waitFor({ state: "attached" });
  state.approvalsUnavailable = true;
  assert.equal(await desktop.evaluate(() => window.review("r1")), false);
  await frame.getByText("Could not open this request. Refresh Wallet and try again.", { exact: true }).waitFor();
  // Drawn anew, Activity still has its last list.
  await frame.locator("#wallet-privacy").click();
  assert.equal(await rows.count(), 1);
  state.approvalsUnavailable = false;
  assert.equal(await desktop.evaluate(() => window.review("r1")), true);
  await frame.getByText("This question is over. Activity shows it.", { exact: true }).waitFor();
});

// What each chain says the address holds, as the page asks for it.
const holds = coins => (path, input) => path === "POST /api/provider/chain/balance"
  ? { body: { status: "ok", data: { balance_hex: `0x${BigInt(coins[input.network] || 0).toString(16)}` } } } : undefined;

test("different coins are never added to one amount", async t => {
  const HALF = 5n * 10n ** 17n, TWO = 2n * 10n ** 18n;
  for (const [coins, text] of [[{ "base-mainnet": HALF }, "0.5 ETH"], [{ "esc-mainnet": TWO, "base-mainnet": HALF }, "2 ELA + 0.5 ETH"], [{}, "0 ELA"]]) {
    for (const prices of text === "0 ELA" ? [{}] : [{}, { BTC: { usd: 1 } }]) {
      const answer = holds(coins);
      const view = await runtimeView(t, "wallet", { accounts: [account], answer: (path, input) =>
        path === "GET /api/wallet/prices" ? { body: { prices } } : answer(path, input) });
      const total = view.frame.locator("#wallet-total-balance"), card = view.frame.locator(".wallet-account .wallet-card-balance");
      await card.filter({ hasText: text }).waitFor();
      assert.equal(await card.textContent(), text);
      if (prices.BTC) assert.equal(await total.textContent(), text);
    }
  }
});

test("a total without the price of a coin that is held says so, and the address names its coins", async t => {
  const HALF = 5n * 10n ** 17n, TWO = 2n * 10n ** 18n;
  const card = view => view.frame.locator(".wallet-account .wallet-card-balance"), says = view => view.frame.locator("#wallet-balance-state");
  const open = (coins, prices) => {
    const answer = holds(coins);
    return runtimeView(t, "wallet", { accounts: [account], answer: (path, input) =>
      path === "GET /api/wallet/prices" ? { body: { prices } } : answer(path, input) });
  };
  // Home got the price of ETH and none for ELA.
  let view = await open({ "esc-mainnet": TWO, "base-mainnet": HALF }, { ETH: { usd: 3000 }, BTC: { usd: 30000 } });
  await view.frame.locator("#wallet-total-balance").filter({ hasText: /1,500|0\.05/ }).waitFor();
  assert.equal(await says(view).textContent(), "1 asset without price. The total is incomplete.");
  assert.equal(await says(view).isVisible(), true);
  assert.equal(await card(view).textContent(), "2 ELA + 0.5 ETH");
  // Nothing is missing when the coin without a price is not held.
  view = await open({ "base-mainnet": HALF }, { ETH: { usd: 3000 }, BTC: { usd: 30000 } });
  await card(view).filter({ hasText: /1,500|0\.05/ }).waitFor();
  assert.equal(await says(view).isVisible(), false);
});

for (const [name, answer, says] of [
  ["could not be checked", { body: { status: "error", code: "upstream_unreachable" } }, "Home could not check this balance."],
  ["is checked and empty", { body: { status: "ok", data: { balance_hex: "0x0" } } }, "Wallet sees no ELA or ETH at this address. If you sent another coin here, it is still at this address, but Wallet cannot show or send it."],
]) {
  test(`Send says what it knows about a balance that ${name}`, async t => {
    const view = await runtimeView(t, "wallet", { accounts: [account], answer: path => path === "POST /api/provider/chain/balance" ? answer : undefined });
    const card = view.frame.locator(".wallet-account .wallet-card-balance"), flow = view.frame.locator("#wallet-hero-back");
    await view.frame.locator("#wallet-total-balance:not(.is-loading)").waitFor();
    await card.filter({ hasText: answer.body.data ? "0 ELA" : "—" }).waitFor();
    await view.frame.getByRole("button", { name: "↗ Send", exact: true }).click();
    const row = flow.getByRole("button", { name: /^Main/ });
    await row.waitFor();
    assert.equal(/No ELA or ETH/.test(await row.textContent()), Boolean(answer.body.data));
    await row.click();
    await flow.getByText(says, { exact: true }).waitFor();
  });
}

test("Create and Receive say that Home cannot send Bitcoin yet", async t => {
  const STAYS = /Home can receive and show Bitcoin\. It cannot send it yet\./;
  const btc = { account_id: "savings", chain_namespace: "bip122:000000000019d6689c085ae165831e93", address: "bc1qw4tn3ck5fvg4xx22dm7a8n7n8j7k4qp99f8r2d",
    proof_type: "managed_btc_p2wpkh", label: "Savings" };
  const view = await runtimeView(t, "wallet", { accounts: [btc], answer: path => path === "POST /api/wallet/qr" ? { body: { svg: "" } } : undefined });
  await view.frame.locator("[data-wallet-create-account]:visible").click();
  const flow = view.frame.locator("#wallet-accounts-back");
  assert.doesNotMatch(await flow.getByRole("button", { name: /^EVM/ }).textContent(), STAYS);
  const row = flow.getByRole("button", { name: /^Bitcoin/ });
  assert.match(await row.textContent(), STAYS);
  await row.click();
  assert.match(await flow.locator(".wallet-modal-header").textContent(), STAYS);
  await flow.getByRole("button", { name: "Back", exact: true }).click();
  await flow.getByRole("button", { name: "Cancel", exact: true }).click();
  await flow.waitFor({ state: "hidden" });
  await view.frame.getByRole("button", { name: "↙ Receive", exact: true }).click();
  assert.match(await view.frame.locator("#wallet-hero-back .wallet-flow-hint").textContent(), STAYS);
});
