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
// Of an EVM address only: Wallet also shows Bitcoin, at an address of its own.
const COINS = "At this address Wallet shows only ELA on Elastos Smart Chain and ETH on Base. Other coins can arrive here, but Wallet cannot show or send them.";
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
  // The line itself is empty again after some seconds, so what it said counts.
  const said = await view.said();
  assert.deepEqual(said.filter(text => text !== "Request signed."), ["Confirm with your passkey to sign."]);
  assert.equal(said.at(-1), "Request signed.");
  await view.frame.locator('[data-wallet-request-id="request:second"]').waitFor();
});

test("an approved payment stays signed when the next read fails", async t => {
  const view = await approve(t, { body: {} }, { decisionComplete: true, summaryFailureAfterDecision: "transport" });
  await view.frame.locator("#wallet-status").filter({ hasText: "Request signed. Wallet could not refresh other requests." }).waitFor();
  assert.doesNotMatch((await view.said()).join("\n"), SAYS_NO);
});

const asksFor = async view => (await view.page.evaluate(() => messages.filter(message => message.type === "home:focus-app")));

test("after the last answer Wallet leads back to the site that asked", async t => {
  // Another request waits: Wallet stays in front.
  const two = await approve(t, { body: {} });
  await two.frame.locator('[data-wallet-request-id="request:first"]').waitFor({ state: "detached" });
  await two.frame.locator("#wallet-total-balance:not(.is-loading)").waitFor();
  assert.deepEqual(await asksFor(two), []);
  for (const press of ["Approve", "Reject"]) {
    const state = { approvals: [payment("request:first")], accounts: [account], requestId: "request:first" };
    state.answer = path => {
      if (!path.endsWith("/managed-approvals/request%3Afirst/approve")) return undefined;
      Object.assign(state.approvals[0], { status: "completed", completed_at: now() });
      return { body: {} };
    };
    const view = await runtimeView(t, "wallet", state);
    await view.frame.getByRole("button", { name: press, exact: true }).click();
    await view.page.waitForFunction(() => messages.some(message => message.type === "home:focus-app"));
    assert.deepEqual(await asksFor(view), [{ type: "home:focus-app", homeToken: "fixture-token", target: "browser" }]);
  }
  // Home did not sign, so the person is still needed here.
  const refused = await approve(t, { status: 400, body: "This request changed. Review it again before you approve it." });
  await refused.frame.locator("#wallet-status").getByText("This request changed. Review it again before you approve it.", { exact: true }).waitFor();
  assert.deepEqual(await asksFor(refused), []);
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
  // Home says of every one of them what it would pay.
  const review = { kind: "payment", transaction: { ...transaction, value: "0xb1a2bc2ec50000", data: "0xa9059cbb" } };
  const signed = { ...payment("request:signed"), status: "completed", created_at: now() - 900, completed_at: now(), review, review_hash: undefined, signed_transaction_hash: SENT };
  const unsent = { ...signed, signed_transaction_hash: undefined };
  const view = await runtimeView(t, "wallet", { accounts: [account], approvals: [signed,
    { ...signed, request_id: "request:sent", completed_at: now() - 60, signed_transaction_hash: undefined, transaction_hash: SENT },
    { ...signed, request_id: "request:number", completed_at: now() - 120, wallet_outcome: "number_used" },
    { ...unsent, request_id: "request:rejected", status: "rejected", completed_at: now() - 180 },
    { ...unsent, request_id: "request:expired", status: "expired", completed_at: now() - 240 },
    { ...unsent, request_id: "request:dismissed", status: "rejected", approved_at: now() - 400, completed_at: now() - 360, transaction_hash: SENT },
    { ...signed, request_id: "request:stopped", completed_at: now() - 420, wallet_outcome: "not_sent" }] });
  await view.frame.getByRole("button", { name: "Activity", exact: true }).click();
  const rows = view.frame.locator("#wallet-activity-drawer .wallet-activity-row");
  await rows.nth(6).waitFor();
  // One more arrives while Activity is open, and waits for an answer.
  view.state.approvals.push({ ...payment("request:waiting"), created_at: now() - 300, review });
  await view.page.evaluate(() => document.getElementById("app").contentWindow
    .postMessage({ type: "elastos:runtime-events", events: [{ kind: "wallet.transaction.requested", scope: "wallet" }] }, "*"));
  await rows.nth(7).waitFor();
  const paid = `Instruction to the contract ${to} on Elastos Smart Chain, sent with 0.05 ELA`;
  assert.deepEqual(await rows.evaluateAll(all => all.map(row => row.querySelector(".wallet-activity-payment")?.textContent || "")),
    ["", paid, "", "", "", "", paid, ""], "only a payment that was sent says what was sent");
  assert.equal(await rows.nth(0).locator("strong").textContent(), "Browser · Signed. Home cannot confirm it was sent.");
  assert.equal(await rows.nth(0).locator(".wallet-activity-icon").textContent(), "!");
  assert((await rows.nth(0).locator("small").textContent()).includes(`Transaction hash: ${SENT}`), "the whole hash can be looked up");
  assert.equal(await rows.nth(1).locator("strong").textContent(), "Browser · Sent transaction");
  assert.equal(await rows.nth(1).locator(".wallet-activity-icon").textContent(), "✓");
  assert.equal(await rows.nth(2).locator("strong").textContent(), "Browser · Not sent. Another payment used its number.");
  assert.equal(await rows.nth(2).locator(".wallet-activity-icon").textContent(), "×");
  assert.doesNotMatch(await rows.nth(2).locator("small").textContent(), /hash|0xcdcd/i, "no chain knows the hash of a payment that was not sent");
  assert.equal(await rows.nth(7).locator("strong").textContent(), "Browser · Not sent. Home stopped before it could send it.");
  assert.equal(await rows.nth(7).locator(".wallet-activity-icon").textContent(), "×");
  assert.doesNotMatch(await rows.nth(7).locator("small").textContent(), /hash|0xcdcd/i, "nothing went out under this hash");
});

// Send, from its button to the page that shows the payment.
async function reviewSend(view) {
  const flow = view.frame.locator("#wallet-hero-back");
  await view.frame.locator(".wallet-account .wallet-chip").first().waitFor();
  await view.frame.getByRole("button", { name: "↗ Send", exact: true }).click();
  await flow.getByRole("button", { name: /1 ELA/ }).click();
  await flow.getByLabel("Amount").fill("1");
  await flow.getByLabel("To address").fill(to);
  await flow.getByRole("button", { name: "Review", exact: true }).click();
  return flow;
}

test("Activity says what a payment sent, to whom and when, and keeps it reachable", async t => {
  const long = now() - 3 * 86400;
  const paid = { ...payment("request:paid"), status: "completed", created_at: long, completed_at: long, review_hash: undefined, transaction_hash: SENT,
    review: { kind: "payment", transaction: { ...transaction, value: "0xb1a2bc2ec50000" } } };
  const signins = Array.from({ length: 13 }, (_, index) => ({ ...payment(`request:newer-${index}`), intent: "browser_personal_sign",
    status: "completed", completed_at: now() - index, review: undefined, review_hash: undefined }));
  const contract = { ...paid, request_id: "request:contract", completed_at: long - 60, chain_namespace: "eip155:8453",
    review: { kind: "payment", transaction: { ...transaction, chain_id: 8453, value: "0x0", data: "0xa9059cbb" } } };
  const view = await runtimeView(t, "wallet", { accounts: [account], approvals: [contract, paid, ...signins] });
  await view.frame.getByRole("button", { name: "Activity", exact: true }).click();
  const drawer = view.frame.locator("#wallet-activity-drawer"), rows = drawer.locator(".wallet-activity-row");
  await rows.nth(11).waitFor();
  assert.equal(await rows.count(), 12);
  await drawer.getByRole("button", { name: "Show more", exact: true }).click();
  await rows.nth(14).waitFor();
  assert.equal(await drawer.getByRole("button", { name: "Show more", exact: true }).count(), 0);
  const row = rows.nth(13);
  assert.equal(await row.locator(".wallet-activity-payment").textContent(), `0.05 ELA on Elastos Smart Chain to ${to}`);
  assert.equal((await row.locator(".wallet-activity-icon").boundingBox()).width, 30, "the long lines leave the mark its room");
  const small = await row.locator("small").textContent();
  assert(small.includes(`Transaction hash: ${SENT}`), small);
  const day = await view.page.evaluate(at => new Date(at * 1000).toLocaleDateString(undefined, { dateStyle: "medium" }), long);
  assert(small.includes(day) && small.includes("3d ago"), small);
  assert.equal(await row.getByRole("button", { name: "Copy transaction hash", exact: true }).getAttribute("data-wallet-copy-address"), SENT);
  assert.equal(await rows.nth(14).locator(".wallet-activity-payment").textContent(), `Instruction to the contract ${to} on Base, sent with 0 ETH`);
  // A refresh keeps what was opened, and the newest row comes first.
  view.state.approvals.push({ ...signins[0], request_id: "request:rejected", status: "rejected", completed_at: now() + 1 });
  await view.page.evaluate(() => document.getElementById("app").contentWindow
    .postMessage({ type: "elastos:runtime-events", events: [{ kind: "wallet.approval.completed", scope: "wallet" }] }, "*"));
  await rows.nth(0).getByText("Browser · Rejected", { exact: false }).waitFor();
  assert.equal(await rows.count(), 16);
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
  const said = await sentences(view), flow = await reviewSend(view);
  await flow.getByRole("button", { name: "Send 1 ELA", exact: true }).click();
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
    assert.equal(await view.frame.getByRole("button", { name: "Send 1 ELA", exact: true }).count(), 0);
    assert.doesNotMatch((await view.said()).join("\n"), /could not be completed|failed|Transaction sent/i);
    await note.getByRole("button", { name: "Open Activity", exact: true }).click();
    const row = view.frame.locator("#wallet-activity-drawer .wallet-activity-row").filter({ hasText: SENT });
    await row.getByText("Wallet · Signed. Home cannot confirm it was sent.").waitFor();
  });
}

test("the review says in Home's words why it does not prepare a payment", async t => {
  const why = "A letter or digit in this address may be wrong. Copy the address again.";
  const view = await runtimeView(t, "wallet", { accounts: [account], balance: true,
    answer: path => path === "POST /api/apps/wallet/wallet/send/review" ? { status: 400, text: why } : undefined });
  const flow = view.frame.locator("#wallet-hero-back");
  await view.frame.locator(".wallet-account .wallet-chip").first().waitFor();
  await view.frame.getByRole("button", { name: "↗ Send", exact: true }).click();
  await flow.getByRole("button", { name: /1 ELA/ }).click();
  await flow.getByLabel("Amount").fill("1");
  await flow.getByLabel("To address").fill(to);
  await flow.getByRole("button", { name: "Review", exact: true }).click();
  await flow.getByText(why).waitFor();
  assert.doesNotMatch(await flow.innerText(), /request failed|400/);
  assert.equal(await flow.getByRole("button", { name: /^(Sign$|Send \d)/ }).count(), 0);
});

// Home's sentence names the cause. The number in front of it and words for the
// developer stay away.
const NOT_DONE = "Wallet action could not be completed.";
for (const [status, says, shows = says] of [
  [409, "This payment was not made. The address already used its number for another payment. Start a new one."],
  [400, "This payment is not the one Wallet showed. Review it again."],
  [400, "Another payment from this address went first. Review this one again."],
  [409, "transaction effect identity was reused with substituted bindings", NOT_DONE],
  [503, "", NOT_DONE],
]) {
  test(`Send shows Home's refusal ${status} as "${shows.slice(0, 40)}"`, async t => {
    const view = await send(t, { status, says });
    await view.frame.locator("#wallet-status").getByText(shows, { exact: true }).waitFor();
    // The payment did not leave, so there is a way back to the form.
    await view.flow.getByText(shows, { exact: true }).waitFor();
    await view.flow.getByRole("button", { name: "Back", exact: true }).click();
    assert.deepEqual([await view.flow.getByLabel("Amount").inputValue(), await view.flow.getByLabel("To address").inputValue()], ["1", to]);
  });
}

test("Approve shows why Home did not sign", async t => {
  const says = "This request changed. Review it again before you approve it.";
  const view = await approve(t, { status: 400, body: says });
  await view.frame.locator("#wallet-status").getByText(says, { exact: true }).waitFor();
  await view.frame.locator('[data-wallet-request-id="request:first"]').waitFor();
});

for (const [status, says, shows] of [
  [400, "insufficient funds for transfer", "This address cannot pay this amount and its fee."],
  [409, "Wallet is closed. Open Home keys to see why.", "Wallet is closed. Open Home keys to see why."],
  [503, "chain provider unavailable", "Home could not prepare this payment. Try again."],
  [502, "<html>Bad Gateway</html>", "Home could not prepare this payment. Try again."],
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
    ["siwe", ["base-mainnet", "esc-mainnet"], `${COINS} Always choose the correct chain in the sending wallet.`],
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

test("Create and Send name the coins that Wallet shows", async t => {
  const view = await runtimeView(t, "wallet", { accounts: [account], answer: path =>
    path === "POST /api/provider/chain/balance" ? { body: { status: "ok", data: { balance_hex: "0x0" } } } : undefined });
  const flow = view.frame.locator("#wallet-hero-back");
  await view.frame.locator(".wallet-account").first().waitFor();
  await view.frame.getByRole("button", { name: "↗ Send", exact: true }).click();
  await flow.getByRole("button", { name: /Main.*No ELA or ETH/s }).click();
  await flow.getByText("Wallet sees no ELA or ETH at this address. If you sent another coin here, it is still at this address, but Wallet cannot show or send it.", { exact: true }).waitFor();
  await flow.getByRole("button", { name: "Done", exact: true }).click();
  await view.frame.locator("[data-wallet-create-account]").first().click();
  await view.frame.getByRole("button", { name: "EVM One address for Elastos Smart Chain and Base. Your passkey controls it." }).click();
  await view.frame.getByText(`Create an EVM address. ${COINS}`, { exact: true }).waitFor();
});

test("the card names both chains of a contract wallet that is linked on two", async t => {
  const contract = { address, proof_type: "siwe_erc1271", connector_id: "wallet-walletconnect", wallet_display_name: "Safe" };
  const view = await runtimeView(t, "wallet", { balance: true, accounts: [{ ...contract, account_id: "one", chain_namespace: "eip155:20" },
    { ...contract, account_id: "two", chain_namespace: "eip155:8453" }] });
  await view.frame.locator(".wallet-account .wallet-chip").first().waitFor();
  const network = await view.frame.locator("#wallet-account-card-network").textContent();
  assert(network.includes("Elastos Smart Chain and Base"), network);
});

// Home refuses in words of its own. What only its helpers say stays out.
const RAW = "EVM RPC request rejected: eth_estimateGas: code -32000: insufficient funds for transfer.";
const CLOSED = "Wallet is closed. Open Home keys to see why.";
for (const [text, shown, review] of [
  [CLOSED, CLOSED, CLOSED],
  [RAW, "Wallet action could not be completed.", "This address cannot pay this amount and its fee."],
  ["Wallet send account is not linked to this Runtime principal", "Wallet action could not be completed.", "Home could not prepare this payment. Try again."],
  ['{"error":"closed"}', "Wallet action could not be completed.", "Home could not prepare this payment. Try again."],
]) {
  test(`a refusal reaches the person as a sentence: ${text.slice(0, 32)}`, async t => {
    const refused = { text, status: text === CLOSED ? 409 : 400 };
    const state = { approvals: [payment("request:first")], accounts: [account], balance: true, requestId: "request:first",
      answer: path => path.endsWith("/approve") || path.endsWith("/send/review") ? refused : undefined };
    const view = await runtimeView(t, "wallet", state);
    await view.frame.locator("#wallet-status").filter({ hasText: "Review this request." }).waitFor();
    await view.frame.getByRole("button", { name: "Approve", exact: true }).click();
    // Home answered, so nothing was signed.
    await view.frame.locator("#wallet-status").filter({ hasText: shown }).waitFor();
    assert.equal(await view.frame.locator("#wallet-status").textContent(), shown);
    const flow = await reviewSend(view);
    await flow.getByText(review, { exact: true }).waitFor();
    assert.equal(await flow.getByRole("button", { name: /^(Sign$|Send \d)/ }).count(), 0);
  });
}

test("while Home sends a payment there is no way back to the form", async t => {
  for (const [answer, end] of [
    [{ body: { completion_status: "complete", transaction_hash: SENT } }, "sent"],
    [{ status: 409, text: CLOSED }, "refused"],
  ]) {
    let arrived, release;
    const asked = new Promise(resolve => { arrived = resolve; }), held = new Promise(resolve => { release = resolve; });
    const view = await runtimeView(t, "wallet", { accounts: [account], balance: true, answer: async path => {
      if (path === "POST /api/apps/wallet/wallet/send/review") return { body: { address, review_hash: HASH, review: { kind: "payment", transaction } } };
      if (path !== "POST /api/apps/wallet/wallet/send") return undefined;
      arrived();
      await held;
      return answer;
    } });
    const flow = await reviewSend(view), sending = flow.getByText("Sending. Do not send again.", { exact: true });
    await flow.getByRole("button", { name: "Send 1 ELA", exact: true }).click();
    await asked;
    await sending.waitFor();
    assert.equal(await flow.getByRole("button").count(), 0);
    // Closed and opened again, Send still shows the same payment.
    await view.frame.locator("body").press("Escape");
    await flow.waitFor({ state: "hidden" });
    await view.frame.getByRole("button", { name: "↗ Send", exact: true }).click();
    await sending.waitFor();
    assert.equal(await flow.getByRole("button").count(), 0);
    release();
    if (end === "sent") {
      await view.frame.locator("#wallet-status").filter({ hasText: "Transaction sent: 0xcdcd…cdcd" }).waitFor();
      await flow.waitFor({ state: "hidden" });
    } else {
      await flow.getByText(CLOSED, { exact: true }).waitFor();
      await flow.getByRole("button", { name: "Back", exact: true }).click();
      assert.deepEqual([await flow.getByLabel("Amount").inputValue(), await flow.getByLabel("To address").inputValue()], ["1", to]);
    }
    assert.equal(view.calls.filter(call => call.path === "/api/apps/wallet/wallet/send").length, 1);
  }
});

test("Send names the most that an address can send, and offers no signature for more", async t => {
  for (const [short, says, has = "1 ELA"] of [
    [{ balance: "0xde0b6b3a7640000", highest_fee: "0x1319718a5000", most: "0xde0a39a35d9b000" },
      "This address has 1 ELA. The fee can be up to 0.000021 ELA, so the most you can send is 0.999979 ELA."],
    [{ balance: "0x1", highest_fee: "0x1319718a5000", most: "0x0" },
      "This address has 0.000000000000000001 ELA. That does not cover the fee, which can be up to 0.000021 ELA.", "less than 0.000001 ELA"],
    [{ balance: "0x1319718a5000", highest_fee: "0x1319718a5000", most: "0x0", extra_fee_unknown: false },
      "This address has 0.000021 ELA. The maximum fee is 0.000021 ELA. That leaves nothing for the payment.", "0.000021 ELA"],
    [{ balance: "0xde0b6b3a7640000", highest_fee: "0x1319718a5000", most: "0xde0a39a35d9b000", extra_fee_unknown: true },
      "This address has 1 ELA. The fee can be up to 0.000021 ELA and Base's extra charge, which Home could not look up, so you can send less than 0.999979 ELA."],
  ]) {
    const view = await runtimeView(t, "wallet", { accounts: [account], balance: true,
      answer: (path, input) => path.endsWith("/send/review") ? { body: { address, short } }
        // Wallet's own look finds what Home found.
        : input?.network === "esc-mainnet" ? { body: { status: "ok", data: { balance_hex: short.balance } } } : undefined });
    const flow = await reviewSend(view);
    await flow.getByText(says, { exact: true }).waitFor();
    assert.equal(await flow.getByRole("button", { name: /^(Sign$|Send \d)/ }).count(), 0);
    // It stands on the form, and nothing has to be typed a second time.
    assert.deepEqual([await flow.getByLabel("Amount").inputValue(), await flow.getByLabel("To address").inputValue()], ["1", to]);
    assert.equal(await flow.getByRole("button", { name: "Back", exact: true }).count(), 0);
    assert.equal(await flow.getByText(/You have/).count(), 0, "one balance, not two");
    // The rest of Wallet names the same balance, and a little is not 0.
    await view.frame.locator(".wallet-account .wallet-chip", { hasText: has }).first().waitFor({ state: "attached" });
    await flow.getByRole("button", { name: "Cancel", exact: true }).click();
    await flow.waitFor({ state: "hidden" });
    await view.frame.getByRole("button", { name: "↗ Send", exact: true }).click();
    await flow.getByRole("button", { name: /1 ELA/ }).click();
    await flow.getByText(`You have ${has} on Elastos Smart Chain.`, { exact: true }).waitFor();
  }
});

test("Activity asks again about a payment that Home could not confirm", async t => {
  const signed = { ...payment("request:signed"), status: "completed", completed_at: now(), review: undefined, review_hash: undefined, signed_transaction_hash: SENT };
  for (const [row, asks] of [[signed, 1], [{ ...signed, wallet_outcome: "number_used" }, 0], [{ ...signed, wallet_outcome: "not_sent" }, 0], [{ ...signed, signed_transaction_hash: undefined, transaction_hash: SENT }, 0]]) {
    const state = { accounts: [account], approvals: [row], answer: path => {
      // The chain has it by now.
      if (path === "POST /api/apps/wallet/wallet/activity/check") state.approvals = [{ ...signed, signed_transaction_hash: undefined, transaction_hash: SENT }];
    } };
    const view = await runtimeView(t, "wallet", state);
    await view.frame.locator("#wallet-total-balance:not(.is-loading)").waitFor();
    await view.frame.getByRole("button", { name: "Activity", exact: true }).click();
    const title = view.frame.locator("#wallet-activity-drawer .wallet-activity-row strong");
    await title.filter({ hasText: asks || row.transaction_hash ? "Browser · Sent transaction" : `Browser · Not sent. ${row.wallet_outcome === "not_sent" ? "Home stopped before it could send it." : "Another payment used its number."}` }).waitFor();
    assert.equal(view.calls.filter(call => call.path.endsWith("/activity/check")).length, asks);
  }
});

test("while a request waits, Activity still opens for a payment that the chain has not confirmed", async t => {
  const signed = { ...payment("request:signed"), status: "completed", completed_at: now(), review: undefined, review_hash: undefined, signed_transaction_hash: SENT };
  const waits = { ...payment("request:waits"), intent: "browser_personal_sign", review: undefined, review_hash: undefined };
  for (const [row, opens] of [[signed, true], [{ ...signed, wallet_outcome: "number_used" }, false], [{ ...signed, wallet_outcome: "not_sent" }, false]]) {
    const view = await runtimeView(t, "wallet", { accounts: [account], approvals: [row, waits] });
    await view.frame.locator("#wallet-total-balance:not(.is-loading)").waitFor();
    const asked = view.page.waitForRequest(request => request.url().endsWith("/activity/check"), { timeout: 5000 }).then(() => true, () => false);
    await view.frame.getByRole("button", { name: "Activity, 1 pending", exact: true }).click();
    assert.equal(await view.frame.locator("#wallet-activity-drawer").isVisible(), opens);
    if (opens) {
      await view.frame.getByText("Browser · Signed. Home cannot confirm it was sent.", { exact: true }).waitFor();
      assert.equal(await asked, true, "the chain is asked once more");
    }
    // Whoever wants to answer finds the request on the page as before.
    assert.equal(await view.frame.locator(".wallet-request:visible").count(), 1);
  }
});

test("a balance that a VPN app hides says so, and any other failure does not", async t => {
  const why = " A VPN app on this computer hides the real address. Turn off its fake-IP mode.";
  const hidden = { status: "error", code: "real_address_unavailable", message: "helper text" };
  const failed = { status: "error", code: "upstream_unreachable", message: "helper text" };
  const read = { status: "ok", data: { balance_hex: "0xde0b6b3a7640000" } };
  const evm = { ...account, proof_type: "siwe" };
  for (const [base, says] of [
    [hidden, "Some balances could not be checked. The total is incomplete." + why],
    [failed, "Some balances could not be checked. The total is incomplete."],
    [null, "Balances could not be checked." + why],
  ]) {
    const view = await runtimeView(t, "wallet", { accounts: [evm], answer: (path, input) => {
      if (path === "POST /api/provider/chain/balance") return { body: !base ? hidden : input.network === "base-mainnet" ? base : read };
    } });
    const line = view.frame.locator("#wallet-balance-state");
    await line.filter({ hasText: "could not be checked" }).waitFor();
    assert.equal(await line.textContent(), says);
    assert.equal(await line.evaluate(node => node.scrollWidth > node.clientWidth + 1), false, "the sentence is cut off");
  }
});

test("Wallet says that sites in Browser need a built-in address", async t => {
  const linked = { account_id: "linked", chain_namespace: "eip155:20", address, proof_type: "siwe", connector_id: "wallet-metamask", label: "Family" };
  const row = async (accounts, leftOut) => {
    const view = await runtimeView(t, "wallet", { accounts, answer: path => leftOut && path === "GET /api/apps/wallet/wallet/summary"
      ? { body: { wallet_accounts: { available: true, accounts, default_accounts: [] }, approval_methods: { left_out: leftOut },
        wallet_approvals: { available: true, pending_count: 0, approval_requests: [] } } } : undefined });
    await view.frame.locator("[data-wallet-account-menu]").first().click();
    const choice = view.frame.locator(".wallet-flow-row").filter({ hasText: "Use by default" });
    return { view, text: await choice.locator("div span").textContent() };
  };
  const one = await row([linked]);
  assert.equal(one.text, "transactions. Sites in Browser need a built-in address");
  assert.equal(await one.view.frame.locator('[data-wallet-method-id="passkey"] .wallet-method-head > div > span').textContent(),
    "Passkey-controlled · Wallet Send and sites in Browser need one");
  const both = await row([linked, { ...linked, account_id: "base", chain_namespace: "eip155:8453" }]);
  assert.equal(both.text, "Choose the chain. Sites in Browser need a built-in address");
  assert.equal((await row([account])).text, "transactions");
  // A release without Browser speaks of no sites in it.
  const without = await row([linked], ["browser", "people"]);
  assert.equal(without.text, "transactions");
  assert.equal(await without.view.frame.locator('[data-wallet-method-id="passkey"] .wallet-method-head > div > span').textContent(),
    "Passkey-controlled · Wallet Send needs one");
});

test("Wallet names Browser only after Home has said that it has one", async t => {
  const linked = { account_id: "linked", chain_namespace: "eip155:20", address, proof_type: "siwe", connector_id: "wallet-metamask", label: "Family" };
  for (const leftOut of [undefined, ["browser"]]) {
    let say; const said = new Promise(done => { say = done; });
    t.after(() => say());
    const view = await runtimeView(t, "wallet", { accounts: [linked], answer: async path => {
      if (path !== "GET /api/apps/wallet/wallet/summary") return undefined;
      await said;
      return { body: { wallet_accounts: { available: true, accounts: [linked], default_accounts: [] }, approval_methods: { left_out: leftOut },
        wallet_approvals: { available: true, pending_count: 0, approval_requests: [] } } };
    } });
    // Hiding the balance draws the whole page, also while Home has not answered.
    const privacy = view.frame.locator("#wallet-privacy");
    const hint = view.frame.locator('[data-wallet-method-id="passkey"] .wallet-method-head > div > span');
    await privacy.click(); await hint.waitFor();
    assert.equal(await hint.textContent(), "Passkey-controlled · Wallet Send needs one");
    say(); await view.frame.locator("[data-wallet-account-menu]").first().waitFor();
    assert.equal(await hint.textContent(), leftOut ? "Passkey-controlled · Wallet Send needs one" : "Passkey-controlled · Wallet Send and sites in Browser need one");
  }
});

// What the person can see of a node: its box inside the window, and nothing over it.
const inSight = locator => locator.evaluate(node => {
  node.style.pointerEvents = "auto"; // The line lets presses through to the page below it.
  const box = node.getBoundingClientRect(), x = box.left + box.width / 2, y = box.top + box.height / 2;
  return { inside: box.height > 0 && box.top >= 0 && box.bottom <= innerHeight && box.left >= 0 && box.right <= innerWidth,
    front: node.contains(document.elementFromPoint(x, y)) || document.elementFromPoint(x, y)?.contains(node) === true };
});
const SEEN = { inside: true, front: true };

for (const [place, viewport] of [["a computer", { width: 1040, height: 520 }], ["a phone", { width: 390, height: 640 }]]) {
  test(`"Transaction sent" stands where the person is until they close it, on ${place}`, async t => {
    let arrived, release;
    const asked = new Promise(resolve => { arrived = resolve; }), held = new Promise(resolve => { release = resolve; });
    const view = await runtimeView(t, "wallet", { accounts: [account], balance: true, answer: async path => {
      if (path === "POST /api/apps/wallet/wallet/send/review") return { body: { address, review_hash: HASH, review: { kind: "payment", transaction } } };
      if (path !== "POST /api/apps/wallet/wallet/send") return undefined;
      arrived();
      await held;
      return { body: { completion_status: "complete", transaction_hash: SENT } };
    } });
    await view.page.setViewportSize(viewport);
    const flow = await reviewSend(view), status = view.frame.locator("#wallet-status");
    await flow.getByRole("button", { name: "Send 1 ELA", exact: true }).click();
    await asked;
    release();
    const note = view.frame.locator("#wallet-modal");
    const sentence = note.getByText(`1 ELA went from Main to ${to}.`, { exact: true });
    await sentence.waitFor();
    await note.getByRole("heading", { name: "Transaction sent", exact: true }).waitFor();
    await note.getByText(SENT).waitFor();
    assert.deepEqual(await inSight(sentence), SEEN);
    // The line at the top of the page goes by itself. The sheet stays.
    await status.filter({ hasText: "Transaction sent: 0xcdcd…cdcd" }).waitFor({ state: "attached" });
    await status.waitFor({ state: "hidden" });
    assert.deepEqual(await inSight(sentence), SEEN);
    await note.getByRole("button", { name: "Done", exact: true }).click();
    await note.waitFor({ state: "hidden" });
    await view.frame.getByRole("button", { name: "↗ Send", exact: true }).click();
    await flow.getByRole("button", { name: /1 ELA/ }).waitFor();
  });

  test(`what Wallet says about a form stands where the person is, on ${place}`, async t => {
    let release;
    const held = new Promise(resolve => { release = resolve; });
    t.after(() => release());
    const view = await runtimeView(t, "wallet", { accounts: [account], balance: true, answer: async path => {
      if (path !== "POST /api/apps/wallet/wallet/send/review") return undefined;
      await held;
      return "lost";
    } });
    await view.page.setViewportSize({ ...viewport, height: 260 });
    const flow = view.frame.locator("#wallet-hero-back"), status = view.frame.locator("#wallet-status");
    await view.frame.locator(".wallet-account .wallet-chip").first().waitFor();
    await view.frame.getByRole("button", { name: "↗ Send", exact: true }).click();
    await flow.getByRole("button", { name: /1 ELA/ }).click();
    await flow.getByLabel("Amount").fill("1,234");
    await view.frame.locator(".wallet-hero.is-morph-back").waitFor();
    const review = flow.getByRole("button", { name: "Review", exact: true });
    await review.evaluate(node => { scrollBy(0, node.getBoundingClientRect().top - 40); });
    assert.ok(await status.evaluate(node => node.parentElement.getBoundingClientRect().top < 0), "the line's own place is out of sight");
    await review.click();
    await status.filter({ hasText: "Write the amount like 0.5." }).waitFor();
    assert.deepEqual(await inSight(status), SEEN);
    // In its own place it is part of the page again.
    await view.page.setViewportSize({ width: 1040, height: 900 });
    await status.evaluate(() => scrollTo(0, 0));
    await review.click();
    await status.filter({ hasText: "Write the amount like 0.5." }).waitFor();
    assert.equal(await status.evaluate(node => getComputedStyle(node).position), "static");
    // On the page that shows the payment, nothing is left of what was wrong before.
    await flow.getByLabel("Amount").fill("1");
    await flow.getByLabel("To address").fill(to);
    await review.click();
    await flow.getByText("Preparing the payment.").waitFor();
    assert.equal(await status.isVisible(), false);
  });
}

test("nothing lies over a request that Wallet opens to be read", async t => {
  const review = { kind: "payment", transaction: { ...transaction, value: "0x0", data: `0x095ea7b3${"f".repeat(128)}` } };
  const view = await runtimeView(t, "wallet", { approvals: [{ ...payment("request:first"), review }], accounts: [account], requestId: "request:first" });
  await view.page.setViewportSize({ width: 1040, height: 520 });
  const status = view.frame.locator("#wallet-status");
  await view.page.evaluate(() => document.getElementById("app").contentWindow
    .postMessage({ type: "elastos:runtime-events", events: [{ kind: "wallet.approval.completed", scope: "wallet" }] }, "*"));
  await view.frame.locator(".wallet-request-danger").evaluate(card => card.scrollIntoView({ block: "start" }));
  await status.filter({ hasText: "Review this request." }).waitFor({ state: "attached" });
  await view.page.evaluate(() => document.getElementById("app").contentWindow
    .postMessage({ type: "elastos:runtime-events", events: [{ kind: "wallet.approval.completed", scope: "wallet" }] }, "*"));
  await view.frame.locator("#wallet-total-balance:not(.is-loading)").waitFor();
  assert.ok(await status.evaluate(node => node.parentElement.getBoundingClientRect().top < 0));
  assert.equal(await status.evaluate(node => getComputedStyle(node).position), "static");
});

test("a payment that ends while another sheet is open waits until that one is closed", async t => {
  let arrived, release;
  const asked = new Promise(resolve => { arrived = resolve; }), held = new Promise(resolve => { release = resolve; });
  const view = await runtimeView(t, "wallet", { accounts: [account], balance: true, answer: async path => {
    if (path === "POST /api/apps/wallet/wallet/send/review") return { body: { address, review_hash: HASH, review: { kind: "payment", transaction } } };
    if (path !== "POST /api/apps/wallet/wallet/send") return undefined;
    arrived();
    await held;
    return { body: { completion_status: "complete", transaction_hash: SENT } };
  } });
  const flow = await reviewSend(view), note = view.frame.locator("#wallet-modal"), form = view.frame.locator("#wallet-accounts-back");
  await flow.getByRole("button", { name: "Send 1 ELA", exact: true }).click();
  await asked;
  await view.frame.locator("body").press("Escape");
  await flow.waitFor({ state: "hidden" });
  await view.frame.locator("[data-wallet-import-recovery-key]").first().click();
  await form.getByLabel("Name").fill("My old address");
  release();
  await view.frame.locator("#wallet-status").filter({ hasText: "Transaction sent: 0xcdcd…cdcd" }).waitFor();
  assert.deepEqual(await inSight(view.frame.locator("#wallet-status")), SEEN);
  assert.equal(await form.getByLabel("Name").inputValue(), "My old address", "nothing takes the form away");
  assert.equal(await note.isVisible(), false);
  await form.getByRole("button", { name: "Cancel", exact: true }).click();
  await note.getByRole("heading", { name: "Transaction sent", exact: true }).waitFor();
});

// What stands on the page until the person closes it. Other work in Wallet that
// ends later, or was begun before, does not take it away and loses nothing.
const MAY_BE_SENT = "This payment may have been sent. Check Activity before you send again.";
const held = () => { let go; const answer = new Promise(resolve => { go = resolve; }); return { answer, go }; };
async function sendAside(t, more = {}, answers = {}) {
  const payment = held(), asked = held();
  const state = { accounts: [account], balance: true, ...more, answer: path => {
    if (path === "POST /api/apps/wallet/wallet/send/review") return { body: { address, review_hash: HASH, review: { kind: "payment", transaction } } };
    if (path === "POST /api/apps/wallet/wallet/send") { asked.go(); return payment.answer; }
    return Object.entries(answers).find(([end]) => path.endsWith(end))?.[1].answer;
  } };
  const view = await runtimeView(t, "wallet", state), flow = await reviewSend(view);
  await flow.getByRole("button", { name: "Send 1 ELA", exact: true }).click();
  await asked.answer;
  // The person does something else while Home sends.
  await flow.getByText("Sending. Do not send again.", { exact: true }).waitFor();
  await view.frame.locator("body").press("Escape");
  await flow.waitFor({ state: "hidden" });
  const note = view.frame.locator("#wallet-modal");
  return { ...view, note, sentence: note.getByText(MAY_BE_SENT, { exact: true }), lose: () => payment.go("lost"),
    menu: async row => {
      await view.frame.locator("[data-wallet-account-menu]").first().click();
      await view.frame.locator("#wallet-accounts-back").getByRole("button", { name: row }).click();
    } };
}

for (const [name, route, row, done] of [["a new name", "/accounts/managed", /^Rename/, "Main renamed."],
  ["a new default", "/wallet/default", /^Use by default/, "Main is now the default for transactions."]]) {
  test(`a payment that may have been sent keeps its sentence when ${name} is saved after it`, async t => {
    const saved = held(), view = await sendAside(t, {}, { [route]: saved });
    await view.menu(row);
    if (route !== "/wallet/default") await view.frame.getByRole("button", { name: "Save", exact: true }).click();
    while (!view.calls.some(call => call.path.endsWith(route))) await view.page.waitForTimeout(10);
    view.lose();
    await view.sentence.waitFor();
    saved.go({ body: {} });
    await view.frame.locator("#wallet-status").getByText(done, { exact: true }).waitFor();
    assert(await view.sentence.isVisible(), "the sentence went although nobody closed it");
    await view.note.getByRole("button", { name: "Done", exact: true }).click();
    await view.note.waitFor({ state: "hidden" });
  });
}

test("a payment and a request that both lost their answer keep both sentences", async t => {
  const approval = held(), view = await sendAside(t, { approvals: [payment("request:first")] }, { "/request%3Afirst/approve": approval });
  await view.frame.getByRole("button", { name: "Approve", exact: true }).click();
  while (!view.calls.some(call => call.path.endsWith("/approve"))) await view.page.waitForTimeout(10);
  view.lose();
  await view.sentence.waitFor();
  approval.go("lost");
  await view.note.getByText("This request may have been signed. Check Activity before you start a new one.", { exact: true }).waitFor();
  assert(await view.sentence.isVisible(), "the second sentence took the place of the first");
  await view.frame.locator("body").press("Escape");
  await view.note.waitFor({ state: "hidden" });
});

test("what the person typed meanwhile is still there after the sentence", async t => {
  const view = await sendAside(t);
  await view.frame.getByRole("button", { name: "Import Wallet key", exact: true }).click();
  const key = view.frame.getByLabel("Wallet recovery key");
  await key.fill("half a key");
  view.lose();
  await view.sentence.waitFor();
  // The first Escape closes the sentence, not the form below it.
  await view.frame.locator("body").press("Escape");
  await view.note.waitFor({ state: "hidden" });
  assert.equal(await key.inputValue(), "half a key");
  await view.frame.getByRole("button", { name: "Cancel", exact: true }).click();
  await key.waitFor({ state: "detached" });
});

test("the advice about a new Recovery Kit is still there after the sentence", async t => {
  const made = held(), view = await sendAside(t, {}, { "/wallet/managed": made });
  await view.frame.locator("[data-wallet-create-account]").first().click();
  await view.frame.getByRole("button", { name: /^EVM/ }).click();
  await view.frame.getByRole("button", { name: "Create", exact: true }).click();
  while (!view.calls.some(call => call.path.endsWith("/wallet/managed"))) await view.page.waitForTimeout(10);
  view.lose();
  await view.sentence.waitFor();
  made.go({ body: {} });
  const advice = view.frame.getByRole("heading", { name: "Save a new Recovery Kit", exact: true });
  await advice.waitFor();
  assert(await view.sentence.isVisible());
  await view.note.getByRole("button", { name: "Done", exact: true }).click();
  await view.note.waitFor({ state: "hidden" });
  await view.page.waitForTimeout(600); // A page that goes needs less than this.
  assert(await advice.isVisible(), "the advice went together with the sentence");
});

test("an answer that comes late closes no page that was opened after it", async t => {
  const saved = held(), view = await sendAside(t, {}, { "/accounts/managed": saved });
  await view.menu(/^Rename/);
  await view.frame.getByRole("button", { name: "Save", exact: true }).click();
  while (!view.calls.some(call => call.path.endsWith("/accounts/managed"))) await view.page.waitForTimeout(10);
  await view.frame.locator("body").press("Escape");
  await view.frame.getByRole("button", { name: "Import Wallet key", exact: true }).click();
  const key = view.frame.getByLabel("Wallet recovery key");
  await key.fill("half a key");
  saved.go({ body: {} });
  await view.frame.locator("#wallet-status").getByText("Main renamed.", { exact: true }).waitFor();
  await view.page.waitForTimeout(600); // A page that goes needs less than this.
  assert.equal(await key.inputValue(), "half a key");
  // The person changes: the sentence was for the one who left.
  view.lose();
  await view.sentence.waitFor();
  await view.frame.locator("html").evaluate(() => globalThis.elastosSheet.retireAll());
  await view.note.waitFor({ state: "hidden" });
  await key.waitFor({ state: "detached" });
});

// The words of what has the focus, and where it stands: "wallet-modal" is the
// sentence or a question over the page, "wallet-accounts-back" a page itself.
const focusOf = view => view.frame.locator("body").evaluate(() => [document.activeElement?.closest("[id^=wallet-]")?.id || "", document.activeElement?.textContent || ""]);
const ADVICE = "Save a new Recovery Kit";
async function createAside(view) {
  await view.frame.locator("[data-wallet-create-account]").first().click();
  await view.frame.getByRole("button", { name: /^EVM/ }).click();
  await view.frame.getByRole("button", { name: "Create", exact: true }).click();
  while (!view.calls.some(call => call.path.endsWith("/wallet/managed"))) await view.page.waitForTimeout(10);
}

test("Tab and Enter answer the sentence, not the page that changed behind it", async t => {
  const made = held(), view = await sendAside(t, {}, { "/wallet/managed": made });
  await createAside(view);
  view.lose();
  await view.sentence.waitFor();
  made.go({ body: {} });
  const advice = view.frame.locator("#wallet-accounts-back h2").filter({ hasText: ADVICE });
  await advice.waitFor();
  assert.deepEqual(await focusOf(view), ["wallet-modal", "Payment not confirmed"], "a page behind the sentence took the focus");
  // Nothing behind it can be reached, however often Tab is pressed.
  for (const key of ["Tab", "Tab", "Tab", "Tab", "Shift+Tab", "Shift+Tab", "Shift+Tab", "Shift+Tab"]) {
    await view.page.keyboard.press(key);
    const [place, words] = await focusOf(view);
    assert(place === "wallet-modal" || !place, `${key} reached "${words.slice(0, 40)}" behind the sentence`);
  }
  await view.note.getByRole("heading").focus();
  await view.page.keyboard.press("Tab");
  assert.deepEqual(await focusOf(view), ["wallet-modal", "Done"]);
  await view.page.keyboard.press("Enter");
  await view.note.waitFor({ state: "hidden" });
  assert(await advice.isVisible(), "Enter closed the page behind the sentence");
  assert.deepEqual(await focusOf(view), ["wallet-accounts-back", ADVICE]);
  // And the page is free again.
  await view.page.keyboard.press("Tab");
  assert.deepEqual(await focusOf(view), ["wallet-accounts-back", "Done"]);
});

// A page of Wallet grows into its place. What lay there slides away meanwhile, and
// a press that began on a button must not end on the section below it.
for (const presentation of ["window", "rail"]) test(`every button of a page is free from the first moment, in the ${presentation}`, async t => {
  const view = await runtimeView(t, "wallet", { presentation, accounts: [account], balance: true, answer: path =>
    path === "POST /api/apps/wallet/wallet/send/review" ? { body: { address, review_hash: HASH, review: { kind: "payment", transaction } } } : undefined });
  const html = view.frame.locator("html");
  await html.evaluate(() => {
    globalThis.pages = {};
    const look = () => {
      for (const button of document.querySelectorAll(".is-morph-back .wallet-modal-actions button")) {
        const box = button.getBoundingClientRect(), x = box.x + box.width / 2, y = box.y + box.height / 2;
        if (globalThis.turning || y < 0 || y >= innerHeight) continue;
        const page = globalThis.pages[button.textContent] ||= { looks: 0, covered: [] }, hit = document.elementFromPoint(x, y);
        page.looks += 1;
        if (hit !== button) page.covered.push(`${hit?.tagName}#${hit?.id}.${hit?.className}`);
      }
      requestAnimationFrame(look);
    };
    look();
  });
  // The page has been looked at from its first frame until nothing moves.
  const still = () => html.evaluate(async () => {
    const frames = async count => { while (count--) await new Promise(requestAnimationFrame); };
    await frames(5);
    await Promise.all(document.getAnimations().filter(one => one.effect.getTiming().iterations !== Infinity).map(one => one.finished.catch(() => {})));
    await frames(2);
  });
  // In the rail the card turns round first, and a button on its edge is no button yet.
  const turn = async (press, end) => {
    await html.evaluate((_, rail) => { globalThis.turning = rail; }, presentation === "rail");
    await press();
    await view.frame.locator(end).waitFor();
    await still();
    await html.evaluate(() => { globalThis.turning = false; });
  };
  const open = ".is-flipped.is-morph-back", closed = "main:not(:has(.is-flipped, [role=dialog]:not(#wallet-modal)))";
  await turn(() => view.frame.locator("[data-wallet-create-account]").first().click(), open);
  await view.frame.getByRole("button", { name: /^EVM/ }).click();
  await still();
  await turn(() => view.frame.locator("body").press("Escape"), closed);
  await turn(() => view.frame.getByRole("button", { name: "Import Wallet key", exact: true }).click(), open);
  await turn(() => view.frame.locator("body").press("Escape"), closed);
  await view.frame.locator(".wallet-account .wallet-chip").first().waitFor();
  await turn(() => view.frame.getByRole("button", { name: "↗ Send", exact: true }).click(), open);
  const flow = view.frame.locator("#wallet-hero-back");
  await flow.getByRole("button", { name: /1 ELA/ }).click();
  await still();
  await flow.getByLabel("Amount").fill("1");
  await flow.getByLabel("To address").fill(to);
  await flow.getByRole("button", { name: "Review", exact: true }).click();
  await flow.getByRole("button", { name: "Send 1 ELA", exact: true }).waitFor();
  await still();
  const pages = await html.evaluate(() => globalThis.pages);
  for (const name of ["Create", "Review", "Send 1 ELA", ...(presentation === "window" ? ["Import"] : [])]) assert(pages[name]?.looks > 3, `${name} was never looked at`);
  assert.deepEqual(Object.fromEntries(Object.entries(pages).map(([name, page]) => [name, [...new Set(page.covered)]])),
    Object.fromEntries(Object.keys(pages).map(name => [name, []])), "something lay over a button");
});
