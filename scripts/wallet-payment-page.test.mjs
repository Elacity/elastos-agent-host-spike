// The last page before money leaves: who, how much and the highest fee stand
// first and large, everything else is on the same page, and the button says
// what it does.
import assert from "node:assert/strict";
import test from "node:test";
import { runtimeView } from "./lib/wallet-runtime-browser.mjs";

const HASH = `0x${"ab".repeat(32)}`, address = `0x${"1".repeat(40)}`, to = `0x${"2".repeat(40)}`;
const transaction = { chain_id: 20, from: address, to, value: "0xde0b6b3a7640000", data: "0x", nonce: "0x5", gas_limit: "0x5208", gas_price: "0x3b9aca00" };
const account = { account_id: "managed", chain_namespace: "eip155:20", address, proof_type: "managed_evm", label: "Everyday" };

async function review(t, { prices, viewport }) {
  const state = { accounts: [account], balance: true };
  state.answer = path => path === "POST /api/apps/wallet/wallet/send/review"
    ? { body: { address, review_hash: HASH, review: { kind: "payment", transaction } } }
    : path === "GET /api/wallet/prices" && prices ? { body: prices } : undefined;
  const view = await runtimeView(t, "wallet", state);
  await view.page.setViewportSize(viewport);
  const flow = view.frame.locator("#wallet-hero-back");
  await view.frame.locator(".wallet-account .wallet-chip").first().waitFor();
  await view.frame.getByRole("button", { name: "↗ Send", exact: true }).click();
  await flow.getByRole("button", { name: /1 ELA/ }).click();
  await flow.getByLabel("Amount").fill("1");
  await flow.getByLabel("To address").fill(to);
  await flow.getByRole("button", { name: "Review", exact: true }).click();
  await flow.getByRole("button", { name: "Send 1 ELA", exact: true }).waitFor();
  return { ...view, flow };
}

const PRICES = { stale: false, unavailable: false, prices: { ELA: { usd: 20 } } };
for (const [place, viewport] of [["a computer", { width: 1040, height: 682 }], ["a phone", { width: 390, height: 732 }]]) {
  test(`the sending page says who, how much and the highest fee first on ${place}, and folds nothing`, async t => {
    const { flow, calls } = await review(t, { prices: PRICES, viewport });
    const lines = await flow.locator(".wallet-request-review").evaluate(section => [...section.querySelectorAll("dt")].map(label => {
      const value = label.nextElementSibling, box = value.getBoundingClientRect(), style = getComputedStyle(value);
      return { label: label.innerText, value: value.innerText, size: parseFloat(style.fontSize), top: box.top,
        whole: value.scrollWidth <= value.clientWidth + 1 && box.height > 0 && box.right <= innerWidth };
    }));
    assert.deepEqual(lines.map(({ label, value }) => [label, value]), [
      ["To", to], ["Amount", "1 ELA"], ["Worth", "about $20.00"], ["Fee, never more than", "0.000021 ELA, less than $0.01"],
      ["Chain", "Elastos Smart Chain"], ["Highest fee", "0.000021 ELA (21000 units at 1000000000 wei)"],
      ["From", address], ["Payment number", "5 (counted by Home for this address)"],
    ]);
    assert.ok(lines.every(line => line.whole), JSON.stringify(lines));
    assert.ok(lines.every((line, index) => !index || line.top >= lines[index - 1].top), "in this order, one below the other");
    const amount = lines[1].size;
    assert.ok(amount >= 22 && lines.every((line, index) => index === 1 || line.size < amount), "the amount is the largest");
    assert.ok(lines[0].top > 0 && lines[0].top < viewport.height / 2, `the page starts at its first line: ${lines[0].top}`);
    assert.equal(await flow.locator("details").count(), 0);
    await flow.getByText("Money you send cannot be called back.", { exact: true }).waitFor();
    assert.deepEqual(await flow.locator(".wallet-modal-actions button").allInnerTexts(), ["Back", "Send 1 ELA"]);
    assert.ok(!calls.some(call => call.path === "/api/apps/wallet/wallet/send"), "reading it sends nothing");
  });
}

test("without a price the page says nothing about dollars", async t => {
  const { flow } = await review(t, { prices: { stale: false, unavailable: true, prices: {} }, viewport: { width: 1040, height: 682 } });
  assert.doesNotMatch(await flow.innerText(), /\$|Worth/);
});

test("with old prices the page says nothing about dollars, and the exact amounts stay", async t => {
  const { flow, frame } = await review(t, { prices: { stale: true, unavailable: false, prices: { ELA: { usd: 20 }, ETH: { usd: 3000 } } },
    viewport: { width: 1040, height: 682 } });
  assert.equal(await frame.locator("#wallet-balance-state").textContent(), "These prices are old. Home could not get new ones.");
  assert.doesNotMatch(await flow.innerText(), /\$|Worth/);
  assert.deepEqual(await flow.locator(".wallet-review-first dd").allInnerTexts(), [to, "1 ELA", "0.000021 ELA"]);
});

// Wallet shows one address as the chosen one, and another one has to pay. Each
// page says so at its top, before anything is typed or sent.
const funded = `0x${"3".repeat(40)}`;
for (const [place, viewport] of [["a computer", { width: 1040, height: 682 }], ["a phone", { width: 390, height: 732 }]]) {
  for (const [name, chosen, balanceOf, says] of [
    ["another wallet is the chosen one", { account_id: "own", chain_namespace: "eip155:20", address, proof_type: "siwe", connector_id: "wallet-metamask", wallet_display_name: "MetaMask", wallet_mark: "metamask" },
      () => "0xde0b6b3a7640000", "MetaMask cannot be used here. You pay from Everyday."],
    ["another wallet without a name is the chosen one", { account_id: "own", chain_namespace: "eip155:20", address, proof_type: "siwe", connector_id: "wallet-metamask" },
      () => "0xde0b6b3a7640000", "MetaMask cannot be used here. You pay from Everyday."],
    ["the chosen address is empty", { ...account, account_id: "empty", label: "New" },
      from => from === funded ? "0xde0b6b3a7640000" : "0x0", "New has no ELA or ETH. You pay from Everyday."],
    ["the chosen address could not be checked", { ...account, account_id: "empty", label: "New" },
      from => from === funded ? "0xde0b6b3a7640000" : "", "Home could not check the balance of New. You pay from Everyday."],
  ]) {
    test(`Send names the address that pays when ${name}, on ${place}`, async t => {
      const payer = "From Everyday · 0x3333…3333", transactionFrom = { ...transaction, from: funded };
      let asked = null;
      const view = await runtimeView(t, "wallet", { accounts: [chosen, { ...account, address: funded }], answer: (path, input) => {
        if (path === "POST /api/provider/chain/balance") {
          const balance_hex = balanceOf(input.address);
          return { body: balance_hex ? { status: "ok", data: { balance_hex } } : { status: "unavailable" } };
        }
        if (path === "POST /api/apps/wallet/wallet/send/review") {
          asked = input.account_id;
          return { body: { address: funded, review_hash: HASH, review: { kind: "payment", transaction: transactionFrom } } };
        }
      } });
      await view.page.setViewportSize(viewport);
      const flow = view.frame.locator("#wallet-hero-back");
      await view.frame.locator(".wallet-account .wallet-chip").first().waitFor();
      await view.frame.getByRole("button", { name: "↗ Send", exact: true }).click();
      // The line of the header, and the note right below it, in what the person sees.
      const top = async (more, last) => {
        const line = flow.locator(".wallet-modal-header .wallet-state");
        await line.getByText(payer + more, { exact: true }).waitFor();
        assert.equal(await flow.locator(".wallet-modal-body > :first-child").textContent(), says);
        await flow.getByRole("button", { name: last }).waitFor();
        await view.frame.locator(".wallet-hero.is-morph-back").waitFor();
      };
      await top(". Choose an asset.", /1 ELA/);
      await flow.getByRole("button", { name: /1 ELA/ }).click();
      await top(" · ELA", "Review");
      await flow.getByLabel("Amount").fill("1");
      await flow.getByLabel("To address").fill(to);
      await flow.getByRole("button", { name: "Review", exact: true }).click();
      await top("", "Send 1 ELA");
      assert.equal(asked, "managed");
      const seen = await flow.evaluate(page => [page.querySelector(".wallet-modal-header .wallet-state"), page.querySelector(".wallet-modal-body > :first-child")]
        .map(node => { const box = node.getBoundingClientRect(); return box.height > 0 && box.top >= 0 && box.bottom <= innerHeight / 2; }));
      assert.deepEqual(seen, [true, true], "both stand in the upper half of what the person sees");
    });
  }
}

test("Send says nothing about another address when the chosen one pays, and refuses a review for another", async t => {
  const { flow } = await review(t, { prices: PRICES, viewport: { width: 1040, height: 682 } });
  assert.equal(await flow.locator(".wallet-modal-header .wallet-state").textContent(), "From Everyday · 0x1111…1111");
  assert.doesNotMatch(await flow.innerText(), /You pay from|cannot be used here/);
  const view = await runtimeView(t, "wallet", { accounts: [account], balance: true, answer: path => path === "POST /api/apps/wallet/wallet/send/review"
    ? { body: { address: funded, review_hash: HASH, review: { kind: "payment", transaction } } } : undefined });
  const other = view.frame.locator("#wallet-hero-back");
  await view.frame.locator(".wallet-account .wallet-chip").first().waitFor();
  await view.frame.getByRole("button", { name: "↗ Send", exact: true }).click();
  await other.getByRole("button", { name: /1 ELA/ }).click();
  await other.getByLabel("Amount").fill("1");
  await other.getByLabel("To address").fill(to);
  await other.getByRole("button", { name: "Review", exact: true }).click();
  await other.getByText("Wallet cannot show this payment, so it cannot be sent.", { exact: true }).waitFor();
  assert.equal(await other.getByRole("button", { name: /^Send \d/ }).count(), 0);
});
