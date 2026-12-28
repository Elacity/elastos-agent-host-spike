import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { bindWebAccess, webAccessRequest as wallet, notAllowedText as walletText, requireSaved as walletSaved } from "../capsules/wallet/browser/wallet-web-access.js";
import { createWalletStateLoader } from "../capsules/wallet/browser/wallet-state.js";
import { askWebAccess, requestedHosts } from "../capsules/home/browser/web-access-confirm.js";
import { webAccessRequest as market, notAllowedText as marketText, requireSaved as marketSaved } from "../capsules/marketplace/browser/web-access.js";

const needs = [
  { host: "base.example", purpose: "balances", network: "base-mainnet" },
  { host: "btc.example", purpose: "balances", network: "btc-mainnet" },
  { host: "prices.example", purpose: "prices" },
];
// The person reads what leaves this Home, and when, before they say yes.
const sendsAddresses = " Each time you open Wallet, it sends your wallet addresses there to check balances.";
// Words people should not have to know.
const jargon = /network|internet|carrier|\brpc\b|\bdid\b|chain/i;

test("Wallet asks only for the balances it was refused, and names each address", () => {
  const one = wallet({ needs, can_allow: true }, new Set(["base-mainnet"]));
  assert.deepEqual(one.hosts, ["base.example", "prices.example"]);
  assert.deepEqual([one.title, one.text], ["See when money arrives", `Wallet looks up your balance and prices on the web.${sendsAddresses}`]);
  assert.equal(one.where, "Balance: base.example. Prices: prices.example.");
  const two = wallet({ needs: needs.slice(0, 2), can_allow: true }, new Set(["base-mainnet", "btc-mainnet"]));
  assert.equal(two.text, `Wallet looks up your balance on the web.${sendsAddresses}`);
  assert.equal(two.where, "Balance: base.example and btc.example.");
  assert.equal(wallet({ needs: needs.slice(0, 2), can_allow: true }, new Set()), null);
  assert.equal(wallet({ needs: [], can_allow: true }, new Set(["base-mainnet"])), null);
  assert.equal(wallet(null, new Set(["base-mainnet"])), null);
});

// The page's own functions, with nothing around them but what they draw into.
async function drawn(state, saved = false) {
  const source = readFileSync(new URL("../capsules/marketplace/browser/marketplace.js", import.meta.url), "utf8");
  const cut = (name) => {
    const start = source.search(new RegExp(`^  (async )?function ${name}\\(`, "m"));
    assert.ok(start > 0, `${name} is in marketplace.js`);
    return source.slice(start, source.indexOf("\n  }\n", start) + 5);
  };
  return new Function("state", "saved", `return (async () => {
    // A read starts, Home saves the yes, the old answer arrives, and after that nothing answers.
    const old = state.webAccess, late = Promise.withResolvers();
    let reads = 0;
    const webAccess = { allow: async () => {}, load: async () => {
      reads += 1;
      if (reads === 1) return late.promise;
      late.resolve(old);
      await reading;
      throw new Error("unavailable");
    } };
    const reading = saved ? readWebAccess() : null;
    const loadShopsData = () => readWebAccess(), loadMediaData = loadShopsData, loadCatalogItems = loadShopsData, loadPayTokens = loadShopsData;
    const els = { storeSections: {} }, icons = {};
    const emptyState = (title) => title, escapeHtml = (text) => text;
    const bindAppActions = () => {};
    ${["readWebAccess", "allowWebAccess", "webAccessNotice", "renderShopsSections", "marketPendingMarkup"].map(cut).join("\n")}
    if (saved) await allowWebAccess();
    renderShopsSections();
    const shops = els.storeSections.innerHTML;
    return { shops, market: marketPendingMarkup(false) };
  })()`)(state, saved);
}

test("a failed read can be tried again unless it is the one that waits for permission", async () => {
  const items = { host: "index.example", purpose: "items" };
  const purchases = { host: "a.example", purpose: "purchases" };
  const state = (needs, more = {}) => ({
    catalogFailed: true, shopsUnavailable: true, webAccessSaves: 0, webAccess: market({ needs, can_allow: true }), ...more,
  });
  const page = (...needs) => drawn(state(needs));
  for (const [answer, retry, allow] of [
    [await page(), true, false],
    [await page(purchases), true, true],
    [await page(items), false, true],
    [await page(items, purchases), false, true],
    // The owner allowed it, and then the next reads failed.
    [await drawn(state([items], { protectedContent: true, mediaTab: "shops" }), true), true, false],
    [await drawn(state([items], { protectedContent: true, mediaTab: "explore" }), true), true, false],
    [await drawn(state([items]), true), true, false],
  ]) {
    assert.equal(answer.shops.includes('data-action="retry-shops"'), retry);
    assert.equal(answer.market.includes('data-action="retry-market"'), retry);
    for (const html of [answer.shops, answer.market]) assert.equal(html.includes('data-action="allow-web-access"'), allow);
  }
});

test("Marketplace names the address of each thing it cannot do", () => {
  const all = [{ host: "index.example", purpose: "items" }, { host: "a.example", purpose: "purchases" }, { host: "b.example", purpose: "purchases" }];
  const request = market({ needs: all, can_allow: true });
  assert.deepEqual(request.hosts, ["index.example", "a.example", "b.example"]);
  assert.equal(request.text, "Marketplace needs your permission to show other people's items from index.example, and to check prices and purchases at a.example and b.example."
    + " Homes that offer these items, and the ElastOS publisher's server, can see which ones you look at.");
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
    assert.doesNotMatch(`${request.text} ${request.title} ${request.where}`, /example/);
  }
});

test("the sentences use ordinary words", () => {
  for (const canAllow of [true, false]) {
    const { title, text, where } = wallet({ needs, can_allow: canAllow }, new Set(["base-mainnet"]));
    assert.doesNotMatch(`${title} ${text} ${where}`, jargon);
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

// Wallet's question is short. The addresses stand small below it.
test("the sentence names every address the button allows, and no other", () => {
  const hosts = ["one.example", "two.example", "three.example", "four.example"];
  const purposes = ["balances", "prices", "items", "purchases", "apps"];
  for (const purpose of purposes) for (const [ask, networks] of [[wallet, new Set(["n"])], [market]]) {
    const all = [...hosts.map((host) => ({ host, purpose, network: "n" })), { host: "unknown.example", purpose: "other" }];
    const request = ask({ needs: all, can_allow: true }, networks);
    if (!request) continue;
    assert.deepEqual(request.hosts, hosts);
    assert.deepEqual((request.where ?? request.text).match(/[a-z]+\.example/g), hosts, purpose);
  }
});

test("Home shows the exact list beside the passkey, and only a yes goes on", async () => {
  const request = { hosts: ["one.example", "two.example"] };
  assert.deepEqual(requestedHosts("wallet", request), request.hosts);
  for (const [target, bad] of [
    ["inbox", request], ["wallet", {}], ["wallet", { hosts: [] }], ["wallet", { hosts: "one.example" }],
    ["wallet", { ...request, note: "x" }], ["wallet", { hosts: ["one.example is safe"] }], ["wallet", { hosts: [1] }],
  ]) assert.equal(requestedHosts(target, bad), null);

  globalThis.document = { createElement: () => ({}) };
  // `end`: what happens while the passkey is asked for.
  const press = async (end) => {
    const parts = {}, asked = [];
    const dialog = {
      open: false,
      querySelector: (id) => (parts[id.replace("#home-web-access-", "")] ??= { replaceChildren(...rows) { this.rows = rows; } }),
      showModal() { this.open = true; },
      close() { this.open = false; this.onclose?.(); },
    };
    const passkey = Promise.withResolvers();
    const answer = askWebAccess(dialog, "wallet", request.hosts, (signal) => {
      // The list stands there before the passkey is asked for, and nothing else has to be pressed.
      asked.push([dialog.open, parts.hosts.rows.map((row) => row.textContent), signal.aborted]);
      signal.addEventListener("abort", () => asked.push("ended"));
      return passkey.promise;
    }).then((token) => ({ token }), (error) => ({ error: error.message }));
    await assert.rejects(askWebAccess(dialog, "wallet", request.hosts, () => assert.fail("one box at a time")), /not allowed/);
    assert.equal(parts.copy.textContent, "Wallet asks to use these 2 addresses:");
    assert.equal(dialog.open, true);
    end(parts, dialog, passkey);
    // A passkey that comes after a no is one that came too late.
    passkey.resolve("late");
    const result = await answer;
    assert.equal(dialog.open, false);
    return [result, asked];
  };
  const shown = [true, request.hosts, false], no = { error: "Web access was not allowed." };
  assert.deepEqual(await press((_parts, _dialog, passkey) => passkey.resolve("token")), [{ token: "token" }, [shown]]);
  assert.deepEqual(await press((parts) => parts.cancel.onclick()), [no, [shown, "ended"]]);
  assert.deepEqual(await press((_parts, dialog) => dialog.close()), [no, [shown, "ended"]], "Escape, a lock, another person");
  assert.deepEqual(await press((_parts, _dialog, passkey) => passkey.reject(new Error("refused"))), [{ error: "refused" }, [shown]]);
});

test("a full list is named, instead of asking for the passkey again", () => {
  for (const [say, saved] of [[walletText, walletSaved], [marketText, marketSaved]]) {
    const answer = (status) => {
      try { saved({ status, ok: status < 300 }); return ""; } catch (error) { return say(error); }
    };
    assert.equal(answer(200), "");
    assert.equal(answer(422), "Home can use 16 publisher addresses. Remove one first, in System > Models > Web access.");
    assert.match(answer(400), /not an address with brackets or colons\. Nothing was changed/);
    assert.doesNotMatch(answer(400), /Remove one/);
    assert.match(answer(409), /list of allowed addresses is full\. Remove one in System > Models > Web access/);
    assert.match(answer(403), /^Nothing was changed/);
    assert.doesNotMatch(answer(409), /passkey/);
  }
});

test("old prices ask for permission too", () => {
  const prices = [{ host: "prices.example", purpose: "prices" }];
  const { title, text, where } = wallet({ needs: prices, can_allow: true }, new Set(), true);
  assert.deepEqual([title, text, where], ["Get new prices", "Wallet looks up prices on the web.", "Prices: prices.example."]);
  assert.equal(wallet({ needs: prices, can_allow: true }, new Set()).title, "See prices");
});


test("Wallet asks Home whenever prices are old, not only when there are none", async () => {
  const parts = { strong: {}, p: {}, small: {}, button: { addEventListener() {} } };
  const section = { querySelector: (name) => parts[name] };
  let reads = 0;
  const access = bindWebAccess({ section, shellHeaders: () => ({}), fetchJson: async () => {
    reads += 1;
    return { needs: [{ host: "prices.example", purpose: "prices" }], can_allow: true };
  } });
  await access.update([], { stale: false, unavailable: false });
  assert.equal(reads, 0);
  assert.equal(section.hidden, true);
  await access.update([], { stale: true, unavailable: false });
  assert.equal(reads, 1);
  assert.equal(section.hidden, false);
  assert.equal(parts.button.hidden, false);
  assert.equal(parts.strong.textContent, "Get new prices");
  assert.equal(parts.small.textContent, "Prices: prices.example.");
});

test("Wallet's old request is gone once Home saved the yes, even if nothing answers after it", async () => {
  const parts = { strong: {}, p: {}, small: {}, button: { addEventListener: (_, listener) => { parts.press = listener; } } };
  const section = { querySelector: (name) => parts[name] };
  const said = [];
  const answer = { needs: [{ host: "prices.example", purpose: "prices" }], can_allow: true };
  let answers = true;
  let late = null;
  const access = bindWebAccess({
    section, shellHeaders: () => ({}), showStatus: (text) => said.push(text),
    requestPasskeyStepUp: async () => "token",
    fetchJson: async () => {
      if (!answers) throw new Error("unavailable");
      return late ? late.promise : answer;
    },
    refresh: async () => {
      // The answer to a read from before the save arrives now, and the next read fails.
      late.resolve(answer);
      await reading;
      await access.update([], { stale: true, unavailable: false });
    },
  });
  await access.update([], { stale: true, unavailable: false });
  assert.equal(section.hidden, false);
  late = Promise.withResolvers();
  const reading = access.update([], { stale: true, unavailable: false });
  answers = false;
  const before = globalThis.fetch;
  globalThis.fetch = async () => ({ ok: true, status: 200 });
  try { await parts.press(); } finally { globalThis.fetch = before; }
  assert.equal(section.hidden, true);
  assert.deepEqual(said, []);
});
