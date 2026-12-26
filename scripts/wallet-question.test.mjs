// Wallet asks on its own page, once, for the balance and the prices together.
// The page is the real one in a real browser; Home's answers are invented.
import assert from "node:assert/strict";
import test from "node:test";
import { runtimeView } from "./lib/wallet-runtime-browser.mjs";

const account = { account_id: "home", address: "0x42e8a1b23597c9d48605f162ab30cd84e9123a71", chain_namespace: "eip155:20",
  proof_type: "managed_evm", label: "Main" };
const NEEDS = [
  { host: "esc.example", purpose: "balances", network: "esc-mainnet" },
  { host: "base.example", purpose: "balances", network: "base-mainnet" },
  { host: "btc.example", purpose: "balances", network: "btc-mainnet" },
  { host: "prices.example", purpose: "prices" },
];
const HOSTS = ["esc.example", "base.example", "prices.example"];

/// A Home that refuses every address until an owner's yes names it.
function home({ accounts = [account], can_allow = true, passkeyError = "" } = {}) {
  const allowed = new Set();
  const refused = { body: { status: "error", code: "carrier_www_unavailable", message: "no" } };
  return { accounts, passkeyError, allowed, async answer(what, input) {
    if (what === "GET /api/apps/wallet/web-access") {
      return { body: { needs: NEEDS.filter(({ host }) => !allowed.has(host)), can_allow } };
    }
    if (what === "POST /api/apps/wallet/web-access") {
      if (input.step_up_token !== "fixture-proof") return { status: 403, body: {} };
      input.hosts.forEach((host) => allowed.add(host));
      return { body: { allowed: input.hosts } };
    }
    if (what === "POST /api/provider/chain/balance") {
      const { host } = NEEDS.find(({ network }) => network === input.network);
      return allowed.has(host) ? { body: { status: "ok", data: { balance_hex: "0x0" } } } : refused;
    }
    if (what === "GET /api/wallet/prices") {
      return { body: allowed.has("prices.example")
        ? { prices: { BTC: { usd: 60000, change_24h: 0 }, ELA: { usd: 2, change_24h: 0 }, ETH: { usd: 3000, change_24h: 0 } }, stale: false }
        : { prices: {}, stale: true, unavailable: true } };
    }
    return undefined;
  } };
}

const passkeys = (page) => page.evaluate(() => messages.filter(({ type }) => type === "elastos.home.passkey-step-up.request/v1")
  .map(({ operation, request }) => ({ operation, request })));

for (const [size, viewport] of [["desk", { width: 1040, height: 720 }], ["phone", { width: 390, height: 844 }]]) {
  test(`one question for the balance and the prices, answered with the passkey, on a ${size}`, async (t) => {
    const state = home();
    const { page, frame, calls } = await runtimeView(t, "wallet", state);
    await page.setViewportSize(viewport);
    const question = frame.locator("#wallet-web-access");
    await question.getByText("See when money arrives", { exact: true }).waitFor();
    await question.getByText("Wallet looks up your balance and prices on the web. Each time you open Wallet, it sends your wallet addresses there to check balances.", { exact: true }).waitFor();
    // As long as nothing was looked up, no false zero and no second message about it.
    assert.match(await frame.locator("#wallet-total-balance").innerText(), /—/);
    assert.equal(await frame.locator("#wallet-balance-state").isVisible(), false);
    // Every address can be read before the yes.
    await question.getByText("Balance: esc.example and base.example. Prices: prices.example.", { exact: true }).waitFor();
    const box = await question.boundingBox();
    assert(box.x >= 0 && box.x + box.width <= viewport.width, `the question fits: ${JSON.stringify(box)}`);
    assert.deepEqual(await passkeys(page), [], "nobody has said yes yet");
    const yes = question.getByRole("button", { name: "Turn on", exact: true });
    await yes.focus();
    await page.keyboard.press("Enter");
    await question.waitFor({ state: "hidden" });
    // The passkey stands for exactly these addresses, and for no other one.
    assert.deepEqual(await passkeys(page), [{ operation: "web-access.allow", request: { hosts: HOSTS } }]);
    const sent = calls.filter(({ method, path }) => method === "POST" && path === "/api/apps/wallet/web-access");
    assert.deepEqual(sent.map(({ input }) => input), [{ hosts: HOSTS, step_up_token: "fixture-proof" }]);
    assert.deepEqual([...state.allowed].sort(), [...HOSTS].sort());
    // Now Home has looked it up: a real zero.
    await frame.locator("#wallet-total-balance").filter({ hasText: /^\D*0(\.0+)?\D*$/ }).waitFor();
    assert.equal(calls.some(({ path }) => path.startsWith("/api/apps/inbox/")), false, "nothing of this goes to Inbox");
  });
}

test("a passkey that was not given changes nothing, and the question stays", async (t) => {
  const state = home({ passkeyError: "Passkey verification was cancelled." });
  const { page, frame, calls } = await runtimeView(t, "wallet", state);
  await frame.getByRole("button", { name: "Turn on", exact: true }).click();
  await frame.getByText("Nothing was changed. Confirm with an owner's passkey to allow this.", { exact: true }).waitFor();
  assert.equal(await frame.locator("#wallet-web-access").isVisible(), true);
  assert.equal((await passkeys(page)).length, 1);
  assert.equal(calls.some(({ method, path }) => method === "POST" && path === "/api/apps/wallet/web-access"), false);
  assert.equal(state.allowed.size, 0);
});

test("a guest reads who can allow it, and gets no button and no address", async (t) => {
  const { frame } = await runtimeView(t, "wallet", home({ can_allow: false }));
  const question = frame.locator("#wallet-web-access");
  await question.getByText("An owner of this Home can allow it in Wallet.", { exact: true }).waitFor();
  assert.equal(await question.getByRole("button").count(), 0);
  assert.doesNotMatch(await question.innerText(), /example/);
});

test("a Wallet without an address asks for nothing", async (t) => {
  const { page, frame, calls } = await runtimeView(t, "wallet", home({ accounts: [] }));
  await frame.locator("#wallet-create-cta").waitFor();
  await frame.locator("#wallet-balance-state").filter({ hasText: "This Home account has no wallet yet." }).waitFor();
  while (!calls.some(({ path }) => path === "/api/wallet/prices")) await page.waitForResponse(/wallet\/prices$/);
  await frame.locator("body").evaluate(() => new Promise((next) => requestAnimationFrame(() => requestAnimationFrame(next))));
  assert.equal(await frame.locator("#wallet-web-access").isVisible(), false);
  assert.equal(calls.some(({ path }) => path === "/api/apps/wallet/web-access"), false);
});
