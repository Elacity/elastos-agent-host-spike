import assert from "node:assert/strict";
import test from "node:test";
import { webAccessRequest as wallet } from "../capsules/wallet/browser/wallet-web-access.js";
import { createWalletStateLoader } from "../capsules/wallet/browser/wallet-state.js";
import { webAccessRequest as market } from "../capsules/marketplace/browser/web-access.js";

const needs = [
  { host: "base.example", purpose: "balances", network: "base-mainnet" },
  { host: "btc.example", purpose: "balances", network: "btc-mainnet" },
  { host: "prices.example", purpose: "prices" },
];
// Words people should not have to know.
const jargon = /network|internet|carrier|\brpc\b|\bdid\b|chain/i;

test("Wallet asks only for the balances it was refused, and names each address", () => {
  const one = wallet({ needs, can_allow: true }, new Set(["base-mainnet"]));
  assert.deepEqual(one.hosts, ["base.example", "prices.example"]);
  assert.equal(one.text, "Wallet needs your permission to check balances at base.example, and to show prices from prices.example.");
  const two = wallet({ needs: needs.slice(0, 2), can_allow: true }, new Set(["base-mainnet", "btc-mainnet"]));
  assert.equal(two.text, "Wallet needs your permission to check balances at base.example and btc.example.");
  assert.equal(wallet({ needs: needs.slice(0, 2), can_allow: true }, new Set()), null);
  assert.equal(wallet({ needs: [], can_allow: true }, new Set(["base-mainnet"])), null);
  assert.equal(wallet(null, new Set(["base-mainnet"])), null);
});

test("Marketplace names the address of each thing it cannot do", () => {
  const all = [{ host: "index.example", purpose: "items" }, { host: "a.example", purpose: "purchases" }, { host: "b.example", purpose: "purchases" }];
  const request = market({ needs: all, can_allow: true });
  assert.deepEqual(request.hosts, ["index.example", "a.example", "b.example"]);
  assert.equal(request.text, "Marketplace needs your permission to show other people's items from index.example, and to check prices and purchases at a.example and b.example.");
  assert.equal(market({ needs: [{ host: "apps.example", purpose: "apps" }], can_allow: true }).text,
    "Marketplace needs your permission to get apps from apps.example.");
  assert.equal(market({ needs: [], can_allow: true }), null);
});

test("a guest reads who can help and gets no button", () => {
  for (const request of [
    wallet({ needs, can_allow: false }, new Set(["base-mainnet"])),
    market({ needs: [{ host: "index.example", purpose: "items" }], can_allow: false }),
    wallet({ needs, can_allow: "true" }, new Set(["base-mainnet"])),
  ]) {
    assert.equal(request.canAllow, false);
    assert.match(request.text, /An owner of this Home can allow it/);
    assert.doesNotMatch(request.text, /example/);
  }
});

test("the sentences use ordinary words", () => {
  for (const canAllow of [true, false]) {
    assert.doesNotMatch(wallet({ needs, can_allow: canAllow }, new Set(["base-mainnet"])).text, jargon);
    assert.doesNotMatch(market({ needs: [{ host: "index.example", purpose: "items" }], can_allow: canAllow }).text, jargon);
  }
});

test("Wallet tells a refused balance from one that failed", async () => {
  const account = { address: "0xab", chain_namespace: "eip155:8453" };
  const load = async (payload) => (await createWalletStateLoader({
    fetchJson: async () => payload, shellHeaders: () => ({}),
  }).loadBalanceRows([account])).find((row) => row.network === "base-mainnet");
  const refused = await load({ status: "error", code: "carrier_www_unavailable", message: "no" });
  assert.equal(refused.refused, true);
  assert.equal(refused.available, false);
  assert.equal((await load({ status: "error", code: "upstream_unreachable" })).refused, false);
});
