// The one place where Home is loud: a website wants a signature that could
// empty the wallet. The real Wallet page in a real browser, invented request.
import assert from "node:assert/strict";
import test from "node:test";
import { runtimeView } from "./lib/wallet-runtime-browser.mjs";

const HASH = `0x${"ab".repeat(32)}`, address = `0x${"1".repeat(40)}`;
const now = () => Math.floor(Date.now() / 1000);
const data = `0x095ea7b3${"0".repeat(24)}${"3".repeat(40)}${"f".repeat(64)}`;
const account = { account_id: "managed", chain_namespace: "eip155:8453", address, proof_type: "managed_evm", label: "Everyday" };
const request = (instruction) => ({ request_id: "swap", status: "pending", intent: "transaction_intent", proof_type: "managed_evm",
  account_id: "managed", capsule_id: "browser", requesting_origin: "https://flower-swap.example", reason: "Approve a transaction.", address,
  chain_namespace: "eip155:8453", created_at: now(), expires_at: now() + 600, review_hash: HASH, review: { kind: "payment", transaction: { chain_id: 8453,
    from: address, to: `0x${"2".repeat(40)}`, value: "0x0", data: instruction, nonce: "0x5", gas_limit: "0x5208", gas_price: "0x3b9aca00" } } });

async function open(t, viewport, instruction = data) {
  const state = { accounts: [account], approvals: [request(instruction)], requestId: "swap" };
  state.answer = path => path.endsWith("/approvals/swap/reject") ? { body: { receipt_status: "rejected" } }
    : path.endsWith("/managed-approvals/swap/approve") ? { body: {} } : undefined;
  const view = await runtimeView(t, "wallet", state);
  await view.page.setViewportSize(viewport);
  const card = view.frame.locator(".wallet-request");
  await card.waitFor();
  return { ...view, card };
}
const red = (color) => { const [r, g, b] = color.match(/\d+/g).map(Number); return r > 170 && r > g + 40 && r > b + 40; };

for (const [place, viewport] of [["a computer", { width: 1040, height: 682 }], ["a phone", { width: 390, height: 732 }]]) {
  test(`the danger is the headline and the safe answer is the large button on ${place}`, async t => {
    const { card, frame, page, calls } = await open(t, viewport);
    const headline = card.getByRole("heading", { name: "This could take your money" });
    const no = card.getByRole("button", { name: "Don’t sign" }).first();
    const approve = card.getByRole("button", { name: "Approve", exact: true });
    const [head, safe, yes, instruction] = await Promise.all([headline, no, approve, card.getByText(data, { exact: true })].map(node => node.boundingBox()));
    const look = await headline.evaluate(node => ({ color: getComputedStyle(node).color, size: parseFloat(getComputedStyle(node).fontSize) }));
    assert.ok(red(look.color) && look.size >= 20, JSON.stringify(look));
    assert.ok(head.y < safe.y && safe.y < instruction.y && instruction.y + instruction.height <= yes.y, "danger, no, the full text, and only then yes");
    assert.ok(safe.height >= 48 && safe.width >= 2 * yes.width, JSON.stringify([safe, yes]));
    const fills = await Promise.all([no, approve].map(node => node.evaluate(button => getComputedStyle(button).backgroundColor)));
    assert.equal(fills[1], "rgba(0, 0, 0, 0)", "the yes does not shine");
    assert.notEqual(fills[0], fills[1]);
    assert.equal(await card.locator("details").count(), 0, "nothing is folded");
    assert.ok(await card.evaluate(node => node.scrollWidth <= node.clientWidth));
    await card.getByText("Asked by flower-swap.example").waitFor();

    // With the keyboard: no comes first, then the text, and yes is last but one.
    await no.focus();
    await page.keyboard.press("Tab");
    const focused = () => frame.locator("*:focus").evaluate(node => node.textContent.trim());
    assert.equal(await focused(), "Read all of it first");
    await page.keyboard.press("Enter");
    assert.equal(await frame.locator("*:focus").getAttribute("class"), "wallet-request-review");
    await page.keyboard.press("Tab");
    assert.equal(await focused(), "Approve");

    await no.click();
    await card.getByText("Request rejected.").waitFor();
    assert.ok(calls.some(call => call.path.endsWith("/approvals/swap/reject")));
    assert.ok(!calls.some(call => call.path.endsWith("/approve")), "nothing was signed");
  });
}

test("yes is out of sight until a long text has been passed, and still needs the passkey", async t => {
  const { card, page, calls } = await open(t, { width: 1040, height: 682 }, `0x${"ab".repeat(6000)}`);
  const approve = card.getByRole("button", { name: "Approve", exact: true });
  await card.getByRole("button", { name: "Don’t sign" }).first().scrollIntoViewIfNeeded();
  assert.ok((await approve.boundingBox()).y > 682, "below the window");
  await approve.click();
  await card.waitFor({ state: "detached" });
  assert.equal((await page.evaluate(() => window.messages)).filter(message => message.type === "elastos.home.passkey-step-up.request/v1").length, 1);
  const sent = calls.find(call => call.path.endsWith("/managed-approvals/swap/approve")).input;
  assert.deepEqual([sent.review_hash, sent.step_up_token], [HASH, "fixture-proof"]);
});
