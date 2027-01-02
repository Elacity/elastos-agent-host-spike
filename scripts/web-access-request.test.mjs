import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { bindWebAccess, webAccessRequest as wallet, notAllowedText as walletText, requireSaved as walletSaved } from "../capsules/wallet/browser/wallet-web-access.js";
import { createWalletStateLoader } from "../capsules/wallet/browser/wallet-state.js";
import { askWebAccess, requestedHosts } from "../capsules/home/browser/web-access-confirm.js";
import { webAccessRequest as market, notAllowedText as marketText, requireSaved as marketSaved } from "../scripts/fixtures/former-pages/marketplace/browser/web-access.js";
import { spoken } from "./words.mjs";
import { createContentReader } from "../scripts/fixtures/former-pages/marketplace/browser/src/content-reads.js";

const update = {
  type: "elastos:runtime-events", schema: "elastos.home.runtime-events/v1",
  events: [{ kind: "web-access.changed", scope: "web-access" }],
};

test("an open Wallet reads balances again when Home reports an address change", () => {
  const source = readFileSync(new URL("../capsules/wallet/browser/wallet.js", import.meta.url), "utf8");
  const handlers = source.slice(source.indexOf("function onRuntimeEvents("), source.indexOf("function onWalletActionClick("));
  const top = {};
  let refreshes = 0;
  const receive = new Function("window", "homeParentOrigin", "refreshWalletState",
    handlers + "\nreturn onRuntimeEvents;")({ top }, "https://home.test", async () => { refreshes++; });
  receive({ source: top, origin: "https://home.test", data: update });
  assert.equal(refreshes, 1);
});

const marketplace = readFileSync(new URL("../scripts/fixtures/former-pages/marketplace/browser/marketplace.js", import.meta.url), "utf8");
function marketFunction(name) {
  const start = marketplace.search(new RegExp(`^  (async )?function ${name}\\(`, "m"));
  assert.ok(start > 0, name);
  return marketplace.slice(start, marketplace.indexOf("\n  }\n", start) + 5);
}

test("Marketplace refreshes permission and retries failed reads on the open tab", async () => {
  const top = {};
  const event = { source: top, origin: "https://home.test", data: update };
  for (const tab of ["discover", "explore", "shops"]) {
    const state = {
      destination: tab === "discover" ? "discover" : "media", mediaTab: tab, protectedContent: true,
      webAccess: { items: true }, webAccessSaves: 0, catalogReadAt: Date.now(),
      catalogLoaded: true, catalogFailed: true, shopsLoaded: true, shopsUnavailable: true,
    };
    const reads = [];
    const receive = new Function("window", "state", "reads", `
      const homeParentOrigin = "https://home.test", CATALOG_STALE_MS = 300000;
      const listingMetadataAsked = new Set(), contentReader = { retryMissingImages() {} };
      const accessWatch = { forget() { reads.push("access"); } }, payTokens = new Map();
      const webAccess = { load: async () => null };
      async function loadCatalogItems() {
        reads.push("catalog"); state.catalogLoaded = true; state.catalogFailed = false;
      }
      const homeToken = "t", publicError = message => message, say = key => key;
      const renderSurfaceState = () => {}, shopFromAnswer = row => row, loadShopAccess = async () => {};
      let offline = true;
      async function fetchWithTimeout() {
        reads.push("shops");
        if (offline) {
          offline = false;
          throw new Error("offline");
        }
        return { ok: true, json: async () => ({ channels: [] }) };
      }
      async function loadPayTokens() { reads.push("tokens"); payTokens.set("token", {}); }
      function renderSections() {}
      function render() { ensureMediaTabData(); state.banner = state.webAccess; }
      ${["handleTrustedHomeMessage", "readWebAccess", "ensureMediaTabData", "loadShopsData"].map(marketFunction).join("\n")}
      return handleTrustedHomeMessage;
    `)({ top }, state, reads);
    async function changed() {
      reads.length = 0;
      await receive(event);
      await new Promise(setImmediate);
      return reads.sort();
    }
    const expected = tab === "discover" ? ["access"] : ["access", tab === "shops" ? "shops" : "catalog", "tokens"];
    assert.deepEqual(await changed(), expected, tab);
    assert.equal(state.webAccess, null, tab);
    assert.equal(state.banner, null, tab);
    if (tab === "shops") {
      assert.equal(state.shopsLoadError, "offline");
      assert.deepEqual(await changed(), ["access", "shops"]);
      assert.equal(state.shopsLoadError, null);
    }
    assert.deepEqual(await changed(), ["access"], "keep successful reads");
  }
});

for (const tab of ["explore", "shops"]) test(`open ${tab} replaces directory results after removal and restoration`, async () => {
  const top = {};
  const state = {
    destination: "media", mediaTab: tab, webAccessSaves: 0, mediaListings: [{ mintId: "mine" }],
    catalog: [{ mintId: "old" }], catalogReady: true, catalogLoaded: true, catalogReadAt: Date.now(),
    shops: [{ address: "old" }], shopsLoaded: true,
  };
  const pending = [];
  const page = new Function("window", "state", "fetchWithTimeout", `
    const homeParentOrigin = "https://home.test", homeToken = "t", CATALOG_STALE_MS = 300000;
    const listingMetadataAsked = new Set(), contentReader = { retryMissingImages() {} };
    const accessWatch = { forget() {} }, payTokens = new Map([["token", {}]]);
    const webAccess = { load: async () => null }, renderSurfaceState = () => {};
    const shopFromAnswer = row => row, catalogItemFromAnswer = row => row, loadShopAccess = async () => {};
    let catalogReadSeq = 0, catalogRetryUsed = true;
    const syncProtectedContent = () => {}, syncOwnedCopies = () => {}, updateInstalledBadge = () => {};
    const syncHomeMenuManifest = () => {}, openPendingModelDetail = () => {}, checkShownRow = () => {};
    const selectDestination = () => ensureMediaTabData();
    function renderSections({ force } = {}) {
      if (!state.menuOpen || force) state.cards = exploreSourceItems();
    }
    ${["handleTrustedHomeMessage", "readWebAccess", "ensureMediaTabData", "loadShopsData",
      "loadCatalogItems", "readCatalogOnce", "exploreSourceItems", "render"].map(marketFunction).join("\n")}
    return { receive: handleTrustedHomeMessage, exploreSourceItems };
  `)({ top }, state, url => new Promise(resolve => pending.push({ url, resolve })));
  const changed = () => page.receive({ source: top, origin: "https://home.test", data: update });
  const answer = async (read, value) => {
    read.resolve({ ok: true, json: async () => value });
    await new Promise(setImmediate);
  };
  const rows = id => ({ items: [{ mintId: id, quantity: "" }], channels: [{ address: id }] });
  state.menuOpen = tab === "explore";
  state.cards = page.exploreSourceItems();
  await changed();
  assert.deepEqual(state.cards, [{ mintId: "mine" }], "an open card menu must not defer removal");
  assert.deepEqual(page.exploreSourceItems(), [{ mintId: "mine" }]);
  assert.deepEqual(state.shops, []);
  assert.equal(pending.length, 1);
  assert.match(pending[0].url, tab === "shops" ? /\/channels$/ : /\/items\b/);
  await changed();
  assert.equal(pending.length, 2);
  await answer(pending[1], { unavailable: true, items: [], channels: [] });
  await answer(pending[0], rows("late"));
  assert.deepEqual(state.catalog, []);
  assert.deepEqual(state.shops, []);
  await changed();
  assert.equal(pending.length, 3);
  await answer(pending[2], rows("new"));
  if (tab === "shops") assert.deepEqual(state.shops, [{ address: "new" }]);
  else assert.deepEqual(page.exploreSourceItems().map(row => row.mintId), ["mine", "new"]);
});

test("Explore requests metadata for exactly the cards drawn across groups and the local shelf", () => {
  const listings = Array.from({ length: 40 }, (_, id) => ({
    id, catalogOnly: id < 25, mimeType: id < 22 || id === 39 ? "video/mp4" : "application/pdf",
  }));
  const groups = marketplace.slice(marketplace.indexOf("const EXPLORE_GROUPS ="), marketplace.indexOf("const EXPLORE_ROW_LIMIT ="));
  const draw = new Function("listings", `
    const say = key => key, escapeHtml = say, escapeAttr = say;
    ${groups}
    const els = { storeSections: {} }, state = { mediaTab: "explore", catalogReady: true, catalogNeedsApproval: true };
    const filteredMediaListings = () => listings, sortExploreListings = rows => rows;
    const shelfNotice = () => "", marketNotice = shelfNotice, renderExploreChips = shelfNotice, bindAppActions = shelfNotice;
    const drawn = [], asked = [];
    function renderMediaCard(row) { drawn.push(row.id); return ""; }
    function requestListingMetadata(rows) { asked.push(...rows.map(row => row.id)); }
    ${["renderExploreSections", "exploreSplitListings", "exploreLocalSectionMarkup", "groupExploreListings",
      "exploreGroupFor", "exploreGroupId"].map(marketFunction).join("\n")}
    return filter => {
      drawn.length = asked.length = 0;
      state.exploreFilter = filter;
      renderExploreSections();
      return { drawn, asked };
    };
  `)(listings);
  const all = draw("all");
  assert.ok(all.drawn.length > 20);
  assert.deepEqual(all.asked, all.drawn);
  const videos = draw("videos");
  assert.deepEqual(videos.drawn, [39, 0, 1, 2]);
  assert.deepEqual(videos.asked, videos.drawn);
});

test("an open Marketplace retries missing titles and covers once after an address change", async () => {
  const functions = ["handleTrustedHomeMessage", "requestListingMetadata", "metadataFacts", "cardTitle"].map(marketFunction).join("\n");
  let available = false;
  const calls = [];
  const reader = createContentReader({
    token: "t", createObjectURL: () => "blob:cover",
    fetchImpl: async path => {
      calls.push(path);
      return { ok: available, json: async () => ({ name: "Harbor" }), blob: async () => ({}) };
    },
  });
  const listing = { mintId: "one", metadataCid: "b" + "a".repeat(55), displayName: "file" };
  const cover = "b" + "c".repeat(55);
  const top = {};
  const page = new Function("window", "contentReader", "listing", "cover", `
    const homeParentOrigin = "https://home.test", state = { destination: "media" };
    const accessWatch = { forget() {} }, readWebAccess = async () => {}, payTokens = new Map([["token", {}]]);
    const listingMetadataAsked = new Set(), listingMetadata = new Map(), itemKey = item => item.mintId;
    const MAX_LISTING_TITLE_CHARS = 100;
    let pending;
    const renderSections = () => { pending = Promise.all([requestListingMetadata([listing]), contentReader.imageUrl(cover)]); };
    const render = renderSections;
    ${functions}
    return { receive: handleTrustedHomeMessage, paint: renderSections, settled: () => pending, title: () => cardTitle(listing) };
  `)({ top }, reader, listing, cover);
  page.paint();
  await page.settled();
  assert.equal(page.title(), "file");
  assert.equal(reader.readyImageUrl(cover), "");
  available = true;
  page.paint();
  await page.settled();
  assert.equal(calls.length, 2);
  const event = { source: top, origin: "https://home.test", data: update };
  page.receive(event);
  await page.settled();
  assert.equal(page.title(), "Harbor");
  assert.equal(reader.readyImageUrl(cover), "blob:cover");
  page.receive(event);
  await page.settled();
  assert.equal(calls.length, 4, "successful reads survive later changes");
});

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
  const source = spoken(readFileSync(new URL("../scripts/fixtures/former-pages/marketplace/browser/marketplace.js", import.meta.url), "utf8"));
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

test("Wallet reports a storage failure separately from a declined change", () => {
  assert.throws(() => walletSaved({ status: 503, ok: false }), error => {
    const message = walletText(error);
    assert.match(message, /storage.*try again/i);
    assert.doesNotMatch(message, /passkey/i);
    return true;
  });
});

test("Wallet names the purpose of the price address in German", () => {
  const previous = elastosWords.language();
  try {
    elastosWords.set("de");
    const ask = wallet({ needs, can_allow: true }, new Set(["base-mainnet"]));
    assert.match(ask.text, /Kontostand und Preise/);
    assert.match(ask.where, /Preise: prices.example/);
  } finally {
    elastosWords.set(previous);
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

test("Wallet distinguishes a saved address from a failed balance refresh", async () => {
  const parts = { strong: {}, p: {}, small: {}, button: { addEventListener: (_, press) => { parts.press = press; } } };
  const section = { querySelector: name => parts[name] };
  const said = [];
  const access = bindWebAccess({
    section, shellHeaders: () => ({}), showStatus: text => said.push(text),
    requestPasskeyStepUp: async () => "token",
    fetchJson: async () => ({ needs, can_allow: true }),
    refresh: async () => { throw new Error("unavailable"); },
  });
  await access.update([{ refused: true, network: "base-mainnet" }], {});
  const before = globalThis.fetch;
  globalThis.fetch = async () => ({ ok: true, status: 200 });
  try { await parts.press(); } finally { globalThis.fetch = before; }
  assert.equal(section.hidden, true);
  assert.equal(said.length, 1);
  assert.match(said[0], /saved|allowed/i);
  assert.match(said[0], /refresh|try again/i);
  assert.doesNotMatch(said[0], /nothing was changed|passkey/i);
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
