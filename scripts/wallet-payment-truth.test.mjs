import test from "node:test";
import assert from "node:assert/strict";
import { runtimeView } from "./lib/wallet-runtime-browser.mjs";

// What Wallet says about a payment, in the real page: after a payment may have
// left, nothing says that it did not, and nothing asks for a second one.
const HASH = `0x${"ab".repeat(32)}`, SENT = `0x${"cd".repeat(32)}`;
const address = `0x${"1".repeat(40)}`, to = `0x${"2".repeat(40)}`;
const now = () => Math.floor(Date.now() / 1000);
const transaction = { chain_id: 20, from: address, to, value: "0xde0b6b3a7640000", data: "0x", nonce: "0x7", gas_limit: "0x5208", gas_price: "0x3b9aca00" };
const account = { account_id: "managed", chain_namespace: "eip155:20", address, proof_type: "managed_evm", label: "Main" };
const payment = id => ({ request_id: id, status: "pending", intent: "transaction_intent", proof_type: "managed_evm", account_id: account.account_id,
  capsule_id: "browser", requesting_app_name: "Browser", reason: "Browser asks you to send a payment on Elastos Smart Chain.", address,
  chain_namespace: "eip155:20", created_at: now(), expires_at: now() + 600, review_hash: HASH, review: { kind: "payment", transaction } });
const SAYS_NO = /could not be completed|failed|unavailable|start a new request/i;

// Every sentence of the status line, also the ones that are replaced at once.
async function sentences(view) {
  await view.frame.locator("#wallet-status").evaluate(node => {
    globalThis.said = [];
    new MutationObserver(() => { if (node.textContent && said.at(-1) !== node.textContent) said.push(node.textContent); })
      .observe(node, { childList: true, characterData: true, subtree: true });
  });
  return () => view.frame.locator("#wallet-status").evaluate(() => said);
}

async function approve(t, answer, after = {}) {
  const state = { approvals: [payment("request:first"), payment("request:second")], accounts: [account], requestId: "request:first" };
  state.answer = path => {
    if (path.endsWith("/managed-approvals/request%3Afirst/approve")) {
      Object.assign(state.approvals[0], { status: "completed", completed_at: now() });
      Object.assign(state, after);
      return answer;
    }
  };
  const view = await runtimeView(t, "wallet", state);
  await view.frame.locator("#wallet-status").filter({ hasText: "Review this request." }).waitFor();
  const said = await sentences(view);
  await view.frame.getByRole("button", { name: "Approve", exact: true }).click();
  return { ...view, said };
}

test("an approved payment is called signed, and the next request shows", async t => {
  const view = await approve(t, { body: {} });
  await view.frame.locator('[data-wallet-request-id="request:first"]').waitFor({ state: "detached" });
  assert.deepEqual((await view.said()).filter(text => text !== "Request signed."), ["Confirm with your passkey to sign."]);
  assert.equal(await view.frame.locator("#wallet-status").textContent(), "Request signed.");
  await view.frame.locator('[data-wallet-request-id="request:second"]').waitFor();
});

test("an approved payment stays signed when the next read fails", async t => {
  const view = await approve(t, { body: {} }, { decisionComplete: true, summaryFailureAfterDecision: "transport" });
  await view.frame.locator("#wallet-status").filter({ hasText: "Request signed. Wallet could not refresh other requests." }).waitFor();
  assert.doesNotMatch((await view.said()).join("\n"), SAYS_NO);
});

test("an approval without an answer may have been signed", async t => {
  const view = await approve(t, "lost");
  const answer = view.frame.locator("#wallet-modal");
  await answer.getByText("This request may have been signed. Check Activity before you start a new one.", { exact: true }).waitFor();
  assert.doesNotMatch((await view.said()).join("\n"), SAYS_NO);
  // The other request still waits, and Activity opens all the same.
  await answer.getByRole("button", { name: "Open Activity", exact: true }).click();
  await view.frame.locator("#wallet-activity-drawer").getByRole("heading", { name: "Recent activity" }).waitFor();
});

test("a request that was signed in another Wallet window is not asked for again", async t => {
  const state = { approvals: [payment("request:first"), payment("request:second")], accounts: [account], requestId: "request:first" };
  const view = await runtimeView(t, "wallet", state);
  await view.frame.locator("#wallet-status").filter({ hasText: "Review this request." }).waitFor();
  const said = await sentences(view);
  Object.assign(state.approvals[0], { status: "completed", completed_at: now() });
  await view.page.evaluate(() => document.getElementById("app").contentWindow
    .postMessage({ type: "elastos:runtime-events", events: [{ kind: "wallet.approval.completed", scope: "wallet" }] }, "*"));
  await view.frame.locator('[data-wallet-request-id="request:first"]').waitFor({ state: "detached" });
  assert.doesNotMatch((await said()).join("\n"), SAYS_NO);
  await view.frame.locator('[data-wallet-request-id="request:second"]').waitFor();
});

test("Activity calls a payment sent only when the chain or the other wallet said so", async t => {
  const signed = { ...payment("request:signed"), status: "completed", completed_at: now(), review: undefined, review_hash: undefined, signed_transaction_hash: SENT };
  const view = await runtimeView(t, "wallet", { accounts: [account], approvals: [signed,
    { ...signed, request_id: "request:sent", completed_at: now() - 60, signed_transaction_hash: undefined, transaction_hash: SENT },
    { ...signed, request_id: "request:number", completed_at: now() - 120, wallet_outcome: "number_used" }] });
  await view.frame.getByRole("button", { name: "Activity", exact: true }).click();
  const rows = view.frame.locator("#wallet-activity-drawer .wallet-activity-row");
  await rows.nth(2).waitFor();
  assert.equal(await rows.nth(0).locator("strong").textContent(), "Browser · Signed. Home cannot confirm it was sent.");
  assert.equal(await rows.nth(0).locator(".wallet-activity-icon").textContent(), "!");
  assert((await rows.nth(0).locator("small").textContent()).includes(`Transaction hash: ${SENT}`), "the whole hash can be looked up");
  assert.equal(await rows.nth(1).locator("strong").textContent(), "Browser · Sent transaction");
  assert.equal(await rows.nth(1).locator(".wallet-activity-icon").textContent(), "✓");
  assert.equal(await rows.nth(2).locator("strong").textContent(), "Browser · Not sent. Another payment used its number.");
  assert.equal(await rows.nth(2).locator(".wallet-activity-icon").textContent(), "×");
  assert.doesNotMatch(await rows.nth(2).locator("small").textContent(), /hash|0xcdcd/i, "no chain knows the hash of a payment that was not sent");
});

// Send, from the form to the passkey, with what Home answers to the last step.
async function send(t, answer, after = {}) {
  const state = { accounts: [account], balance: true };
  const signed = { ...payment("request:send"), capsule_id: "wallet", requesting_app_name: "Wallet", reason: "Wallet sends 1 native units on esc-mainnet",
    status: "completed", completed_at: now(), review: undefined, review_hash: undefined };
  state.answer = path => {
    if (path === "POST /api/apps/wallet/wallet/send/review") return { body: { address, review_hash: HASH, review: { kind: "payment", transaction } } };
    if (path !== "POST /api/apps/wallet/wallet/send") return undefined;
    state.approvals.push({ ...signed, ...(answer.sent ? { transaction_hash: SENT } : { signed_transaction_hash: SENT }) });
    Object.assign(state, after);
    return answer.lost ? "lost" : { status: answer.status, body: answer.status ? answer.says || "" : { completion_status: answer.sent ? "complete" : "unknown",
      transaction_hash: SENT, approval_request: { ...signed, signed_result: { transaction_hash: SENT, signed_transaction: "0x02" } } } };
  };
  const view = await runtimeView(t, "wallet", state);
  const said = await sentences(view), flow = view.frame.locator("#wallet-hero-back");
  await view.frame.locator(".wallet-account .wallet-chip").first().waitFor();
  await view.frame.getByRole("button", { name: "↗ Send", exact: true }).click();
  await flow.getByRole("button", { name: /1 ELA/ }).click();
  await flow.getByLabel("Amount").fill("1");
  await flow.getByLabel("To address").fill(to);
  await flow.getByRole("button", { name: "Review", exact: true }).click();
  await flow.getByRole("button", { name: "Sign", exact: true }).click();
  return { ...view, said, flow };
}

for (const [name, answer] of [["Home cannot say whether the chain took it", {}], ["Home's answer is lost", { lost: true }],
  ["something between gave up", { status: 504 }]]) {
  test(`Send says that a payment may have been sent when ${name}`, async t => {
    const view = await send(t, answer);
    const note = view.frame.locator("#wallet-modal");
    await note.getByText("This payment may have been sent. Check Activity before you send again.", { exact: true }).waitFor();
    if (!answer.lost && !answer.status) await note.getByText(SENT).waitFor();
    // The form is gone, so nothing here can send it a second time.
    await view.flow.waitFor({ state: "hidden" });
    assert.equal(await view.frame.getByRole("button", { name: "Sign", exact: true }).count(), 0);
    assert.doesNotMatch((await view.said()).join("\n"), /could not be completed|failed|Transaction sent/i);
    await note.getByRole("button", { name: "Open Activity", exact: true }).click();
    const row = view.frame.locator("#wallet-activity-drawer .wallet-activity-row").filter({ hasText: SENT });
    await row.getByText("Wallet · Signed. Home cannot confirm it was sent.").waitFor();
  });
}

// Home's sentence names the cause. The number in front of it and words for the
// developer stay away.
const NOT_DONE = "Wallet action could not be completed.";
for (const [status, says, shows = says] of [
  [409, "This payment was not made. The address already used its number for another payment. Start a new one."],
  [400, "This payment is not the one Wallet showed. Review it again."],
  [409, "transaction effect identity was reused with substituted bindings", NOT_DONE],
  [503, "", NOT_DONE],
]) {
  test(`Send shows Home's refusal ${status} as "${shows.slice(0, 40)}"`, async t => {
    const view = await send(t, { status, says });
    await view.frame.locator("#wallet-status").getByText(shows, { exact: true }).waitFor();
    // The payment did not leave, so the sheet is still there.
    await view.flow.getByRole("button", { name: "Sign", exact: true }).waitFor();
  });
}

test("Approve shows why Home did not sign", async t => {
  const says = "This request changed. Review it again before you approve it.";
  const view = await approve(t, { status: 400, body: says });
  await view.frame.locator("#wallet-status").getByText(says, { exact: true }).waitFor();
  await view.frame.locator('[data-wallet-request-id="request:first"]').waitFor();
});

for (const [status, says, shows] of [
  [400, "insufficient funds for transfer", "insufficient funds for transfer"],
  [409, "Wallet is closed. Open Home keys to see why.", "Wallet is closed. Open Home keys to see why."],
  [503, "chain provider unavailable", "Wallet could not prepare this payment. Try again."],
  [502, "<html>Bad Gateway</html>", "Wallet could not prepare this payment. Try again."],
]) {
  test(`Review shows "${shows}" when Home answers ${status}`, async t => {
    const view = await runtimeView(t, "wallet", { accounts: [account], balance: true,
      answer: path => path === "POST /api/apps/wallet/wallet/send/review" ? { status, body: says } : undefined });
    const flow = view.frame.locator("#wallet-hero-back");
    await view.frame.locator(".wallet-account .wallet-chip").first().waitFor();
    await view.frame.getByRole("button", { name: "↗ Send", exact: true }).click();
    await flow.getByRole("button", { name: /1 ELA/ }).click();
    await flow.getByLabel("Amount").fill("1");
    await flow.getByLabel("To address").fill(to);
    await flow.getByRole("button", { name: "Review", exact: true }).click();
    await flow.getByText(shows, { exact: true }).waitFor();
  });
}

test("Activity names an answered request for paid content", async t => {
  const paid = { ...payment("request:paid"), intent: "protected_content_rights_signature", status: "rejected", review: undefined, review_hash: undefined };
  const view = await runtimeView(t, "wallet", { accounts: [account], approvals: [paid] });
  await view.frame.getByRole("button", { name: "Activity", exact: true }).click();
  await view.frame.locator("#wallet-activity-drawer .wallet-activity-row").getByText("Browser · Rejected paid content request", { exact: true }).waitFor();
});

test("a sent payment stays sent when the next read fails", async t => {
  const view = await send(t, { sent: true }, { decisionComplete: true, summaryFailureAfterDecision: "transport" });
  await view.frame.locator("#wallet-status").filter({ hasText: "Transaction sent: 0xcdcd…cdcd. Wallet could not refresh your balances." }).waitFor();
  assert.doesNotMatch((await view.said()).join("\n"), SAYS_NO);
});

test("Receive says on which chain a contract wallet exists, and only that chain is read", async t => {
  const contract = { account_id: "contract", chain_namespace: "eip155:20", address, proof_type: "siwe_erc1271", connector_id: "wallet-walletconnect", wallet_display_name: "Safe" };
  for (const [proof_type, chains, hint] of [
    ["siwe_erc1271", ["esc-mainnet"], "This is a contract wallet. It exists only on Elastos Smart Chain. Coins sent to this address on another chain may be lost."],
    // A kind of address that Wallet does not know counts for its own chain only.
    ["siwe_later", ["esc-mainnet"], "Send only Elastos Smart Chain assets to this address. Other assets may be lost."],
    ["siwe", ["base-mainnet", "esc-mainnet"], "This EVM address can receive assets on supported EVM networks. Always choose the correct chain in the sending wallet."],
  ]) {
    const view = await runtimeView(t, "wallet", { accounts: [{ ...contract, proof_type }], balance: true, answer: path => path === "POST /api/wallet/qr" ? { body: { svg: "" } } : undefined });
    await view.frame.locator(".wallet-account .wallet-chip").first().waitFor();
    assert.deepEqual([...new Set(view.calls.filter(call => call.path === "/api/provider/chain/balance").map(call => call.input.network))].sort(), chains);
    await view.frame.getByRole("button", { name: "↙ Receive", exact: true }).click();
    assert.equal(await view.frame.locator("#wallet-hero-back .wallet-flow-hint").textContent(), hint);
    const network = proof_type === "siwe" ? "(EVM)" : "(Elastos Smart Chain)";
    assert((await view.frame.locator(".wallet-account .wallet-card-address").first().textContent()).endsWith(network));
  }
});

test("the card names both chains of a contract wallet that is linked on two", async t => {
  const contract = { address, proof_type: "siwe_erc1271", connector_id: "wallet-walletconnect", wallet_display_name: "Safe" };
  const view = await runtimeView(t, "wallet", { balance: true, accounts: [{ ...contract, account_id: "one", chain_namespace: "eip155:20" },
    { ...contract, account_id: "two", chain_namespace: "eip155:8453" }] });
  await view.frame.locator(".wallet-account .wallet-chip").first().waitFor();
  const network = await view.frame.locator("#wallet-account-card-network").textContent();
  assert(network.includes("Elastos Smart Chain and Base"), network);
});
