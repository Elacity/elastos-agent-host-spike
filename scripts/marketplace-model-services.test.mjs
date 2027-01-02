import { isOver, passView } from "../scripts/fixtures/former-pages/marketplace/browser/src/app-pass.js";
import { foundAction, foundApps, installFoundApp, missingServices } from "../scripts/fixtures/former-pages/marketplace/browser/src/found-apps.js";
import { BUY_PROGRESS_SCHEMA_V1, buyOutcomeFromAnswer } from "../scripts/fixtures/former-pages/marketplace/browser/src/listing.js";
import { DOWNLOAD_NO_ACCESS_COPY, downloadRefusalCopy, parseBuyOfferAnswer } from "../scripts/fixtures/former-pages/marketplace/browser/src/market-listing.js";
import { detailPublisher, rowSubtitle } from "../scripts/fixtures/former-pages/marketplace/browser/model-services.js";
import assert from "node:assert/strict";
import { test } from "node:test";
import { readFileSync } from "node:fs";
import vm from "node:vm";
import { sharedModelOffers } from "../scripts/fixtures/former-pages/marketplace/browser/model-services.js";
import { spoken } from "./words.mjs";

const offer = () => ({
  id: "remote:grant-one:model:hosted-one", title: "Shared writing model", operation: "text.generate",
  input_modalities: ["text/plain"], output_modalities: ["text/plain"],
  remote_service: { grant_id: "grant-one", display_name: "Owner Home", expires_at: 200 },
  hosted: { backend_provider_label: "Venice", requested_selector: "writing-model", payer: "this Home" },
  policy: { concurrency_limit: 1, input_bytes_limit: 4096, runtime_ms_limit: 30000 },
});

test("shared cards retain exact grant identity and consumer-facing execution facts", () => {
  const input = offer();
  const [card] = sharedModelOffers({ status: "ok", data: { offers: [input] } }, 100);
  assert.equal(card.id, input.id);
  assert.equal(card.owner, "Owner Home");
  const rows = Object.fromEntries(card.facts.detailRows.map(row => [row.term, row.value]));
  assert.equal(rows.Processor, "Venice");
  assert.equal(rows.Payer, "Provider Home (Owner Home)");
  assert.equal(rows["Prompt destination"], "Owner Home, then Venice");
  assert.match(rows.Limits, /1 run at a time.*4096 bytes.*30 seconds/);
});

test("only current text offers with matching grant identity become shared cards", () => {
  const local = { ...offer(), id: "model:local", remote_service: undefined };
  const decision = { ...offer(), operation: "decision.evaluate" };
  assert.deepEqual(sharedModelOffers({ offers: [local, decision] }, 100), []);
  for (const remote_service of [
    { ...offer().remote_service, grant_id: "other" },
    { ...offer().remote_service, expires_at: 100 },
    { ...offer().remote_service, expires_at: "200" },
  ]) assert.throws(() => sharedModelOffers({ offers: [{ ...offer(), remote_service }] }, 100));
  assert.throws(() => sharedModelOffers({ offers: [offer(), offer()] }, 100));
  assert.throws(() => sharedModelOffers({ offers: {} }, 100));
});

test("Home accepts an exact remote offer handoff and rejects extra authority or malformed IDs", () => {
  const source = spoken(readFileSync(new URL("../capsules/home/browser/home-shell-host.js", import.meta.url), "utf8"));
  const fn = source.slice(source.indexOf("function marketplaceAssistantHandoffQuery("), source.indexOf("function hasExactMessageKeys("));
  const context = vm.createContext({ MODEL_CONTENT_CID: /^bafy[a-z2-7]{20,}$/, MODEL_OFFER_ID: /^model:/ });
  vm.runInContext(fn, context);
  const check = query => context.marketplaceAssistantHandoffQuery(query);
  assert.equal(check({ offer_id: offer().id }), true);
  for (const query of [{ offer_id: "model:hosted-private" }, { offer_id: offer().id, grant: "new" },
    { offer_id: "remote:grant-one:" }, { offer_id: "remote:grant-one:model/bad" }, null, []]) assert.equal(check(query), false);
});

test("one refresh reads only granted shared models, never Services offers, and says when it fails", async () => {
  const source = spoken(readFileSync(new URL("../scripts/fixtures/former-pages/marketplace/browser/marketplace.js", import.meta.url), "utf8"));
  const fn = source.slice(source.indexOf("  async function loadSharedModels()"), source.indexOf("  async function loadCatalogData()"));
  for (const readFails of [false, true]) {
    const urls = [];
    const toasts = [];
    const state = { destination: "models", remoteAvailability: [{ status: "stale" }] };
    const context = vm.createContext({ state, homeToken: "fixture", render() {}, AbortSignal,
      showToast: (message, isError) => toasts.push([message, isError]),
      sharedModelOffers: payload => sharedModelOffers(payload, 100),
      fetch: async url => {
        urls.push(url);
        if (readFails) throw new Error("offers unavailable");
        return { ok: true, json: async () => ({ offers: [offer()] }) };
      },
    });
    vm.runInContext(fn, context);
    await context.loadSharedModels();
    assert.deepEqual(urls, ["/api/provider/model/offers_list"], "Services is hidden, so Marketplace never reads its offers");
    assert.deepEqual(Array.from(state.sharedModels, model => model.id), readFails ? [] : [offer().id]);
    assert.equal(state.remoteAvailability.length, 0);
    assert.deepEqual(toasts, readFails ? [["Couldn’t load shared models.", true]] : []);
    assert.equal(state.sharedLoading, false);
  }
  assert.doesNotMatch(source, /target: "services"|\/api\/apps\/services\//, "Marketplace never opens or reads Services");
});

test("Models show catalog and shared rows in one list, and a plain line when the catalog is unverified", () => {
  const source = spoken(readFileSync(new URL("../scripts/fixtures/former-pages/marketplace/browser/marketplace.js", import.meta.url), "utf8"));
  const els = { storeSections: { innerHTML: "" } };
  const state = { search: "", sharedLoading: false, modelCatalogState: "verified", remoteAvailability: [],
    sharedModels: [] };
  let local = [];
  const context = vm.createContext({ state, els, MODEL_ICON: {}, icons: { search: "" },
    filteredByDestination: () => local, renderAppRow: app => `<article class="store-row">${app.name}</article>`,
    skeletonRows: () => "skeleton", emptyState: (title, description) => `empty:${title}|${description}`,
    escapeHtml: String, escapeAttr: String, appIconHtml: () => "", bindAppActions() {} });
  vm.runInContext(source.slice(source.indexOf("  function renderModels()"), source.indexOf("  function renderCategorySections()")), context);
  const html = () => els.storeSections.innerHTML;

  context.renderModels();
  assert.equal(html(), "empty:No models to show|Choose another category from the sidebar.");
  state.modelCatalogState = "unavailable";
  context.renderModels();
  assert.equal(html(), "empty:Models are not available right now.|");
  state.modelCatalogState = "unconfigured";
  context.renderModels();
  assert.match(html(), /^empty:No models to show\|This version of Home offers none that run on it\. .*open System, then Models\.$/);
  state.sharedLoading = true;
  context.renderModels();
  assert.equal(html(), "skeleton");

  state.sharedLoading = false;
  local = [{ name: "Catalog model" }];
  state.sharedModels = [{ id: "remote:one", title: "Shared writing model", owner: "Owner Home" }];
  context.renderModels();
  assert.equal((html().match(/<article class="store-row/g) || []).length, 2);
  assert(html().indexOf("Catalog model") < html().indexOf("Shared writing model"), "catalog models come first");
  assert.match(html(), /<div class="store-row-sub">Shared by Owner Home<\/div>/);
  assert.doesNotMatch(html(), /class="badge/, "model rows carry no badge, like app rows");
  assert.doesNotMatch(html(), /store-section-head|Run on this Home|Shared with you|Nothing shared|Refresh|internet/);
});

function publisherFixture() {
  const source = spoken(readFileSync(new URL("../scripts/fixtures/former-pages/marketplace/browser/marketplace.js", import.meta.url), "utf8"));
  const context = vm.createContext({
    state: {}, detailPublisher, rowSubtitle, homeToken: "fixture", publicError: (value, otherwise = "") => value || otherwise,
    publicTitle: capsule => capsule.name, publicDescription: () => "", appCategory: () => "apps",
    catalogIconRoute: () => "", appIcon: () => "", appGradient: () => "", appBadges: () => [],
    acceptedContentLabels: () => [], executableActions: () => [], appSortKey: app => app.id,
  });
  for (const [start, end] of [
    ["  async function loadCatalogData()", "  async function loadMediaData()"],
    ["  function catalogErrorMessage(", "  async function fetchWithTimeout("],
    ["  function listedInMarketplace(", "  function appCategory("],
    ["  function packageLabel(", "  function openApp("],
  ]) vm.runInContext(source.slice(source.indexOf(start), source.indexOf(end)), context);
  return context;
}

test("only a Runtime-verified signer gives a publisher line; authors and signature claims give none", () => {
  const context = publisherFixture();
  for (const author of [undefined, "", "Unknown publisher", "ElastOS", "elastos"]) {
    for (const signature_state of ["invalid", { malformed: true }, "catalog-signature-verified"]) {
      for (const publisher_did of [undefined, "", "ElastOS", { did: "did:key:z" }]) {
        const app = context.capsuleToApp({ name: "fixture", role: "app", source: "installed", author, signature_state,
          publisher_did, upstream_origin: "github.com/ipfs/kubo" }, new Map(), []);
        assert.equal(context.detailPublisher(app), "");
        assert.equal(context.rowSubtitle(app), "");
        assert.equal(context.packageLabel(app), "Publisher verification unavailable");
        assert.doesNotMatch(context.signatureLabel(app), /Runtime verified|Verified publisher/);
      }
    }
  }
  const signed = context.capsuleToApp({ name: "library", role: "app", source: "installed", author: "elastos",
    publisher_did: "did:key:zRelease" }, new Map(), []);
  assert.equal(context.detailPublisher(signed), "Verified publisher");
  assert.equal(context.rowSubtitle(signed), "Verified publisher");
  assert.equal(signed.developer, "did:key:zRelease");
  assert.equal(context.packageLabel(signed), "Release signature verified");
});

test("nobody verified the publisher of an app the owner installed, so no label says so", () => {
  const context = publisherFixture();
  const app = (extra) => context.capsuleToApp({ name: "notes", role: "app", source: "installed-app",
    publisher_did: "did:key:zOther", publisher_key: "ab12-cd34", publisher_approved: true, launchable: false,
    signature_state: "verified-at-install", ...extra }, new Map(), []);
  assert.equal(context.rowSubtitle(app()), "Publisher you approved · ab12-cd34");
  assert.equal(context.rowSubtitle(app({ publisher_approved: false })), "Publisher no longer approved · ab12-cd34");
  assert.equal(context.packageLabel(app()), "Signed by its publisher");
  // Two apps with one name are two rows, and one that cannot open can still be removed.
  assert.notEqual(app().id, app({ publisher_did: "did:key:zThird" }).id);
  assert.equal(context.listedInMarketplace({ source: "installed-app", launchable: false }), true);
});

test("Marketplace lists only what a person can open or get", async () => {
  const context = publisherFixture();
  const capsules = [
    { name: "library", role: "app", launchable: true, launch_target: "library" },
    { name: "wallet-metamask", role: "app", launchable: true, launch_target: "wallet-metamask" },
    { name: "documents", role: "viewer", launchable: true, launch_target: "documents" },
    { name: "gba-ucity", role: "content", launchable: true, launch_target: "gba-ucity" },
    { name: "archive-manager", role: "viewer", launchable: false, launch_target: "archive-manager" },
    { name: "home", role: "app", launchable: false },
    { name: "home-gui", role: "shell", launchable: true, launch_target: "home-gui" },
    { name: "object-provider", role: "provider", launchable: false },
    { name: "kubo", role: "content", launchable: false },
    { name: "no-target", role: "app", launchable: true },
    { name: "model", source: "signed-model-catalog", role: "content", installed: false, launchable: false,
      cid: `bafybei${"a".repeat(52)}`, publisher_did: "did:key:zFixture", content_size_bytes: 1024,
      signature_state: "catalog-signature-verified" },
  ];
  context.fetch = async url => ({ ok: true, json: async () => url.endsWith("catalog")
    ? { model_catalog_state: "verified", capsules } : { interfaces: [] } });
  await context.loadCatalogData();
  assert.deepEqual([...context.state.apps.map(app => app.id)].sort(),
    ["documents", "gba-ucity", "library", `model:bafybei${"a".repeat(52)}`, "wallet-metamask"]);
});

test("an answer that broke off on its way is no list without apps", async () => {
  for (const lost of ["catalog", "interfaces"]) {
    const context = publisherFixture();
    context.fetch = async url => ({ ok: true, json: async () => {
      if (url.endsWith(lost)) throw new TypeError("network error");
      return { model_catalog_state: "verified", capsules: [], interfaces: [] };
    } });
    await context.loadCatalogData();
    assert.match(context.state.appLoadError, /could not be loaded/, lost);
  }
});

test("invalid or unavailable model catalog verification clears publisher cards", async () => {
  const context = publisherFixture();
  const model = { name: "fixture", source: "signed-model-catalog", role: "content", installed: false, launchable: false,
    cid: `bafybei${"a".repeat(52)}`, publisher_did: "did:key:zFixture", content_size_bytes: 1024,
    signature_state: "catalog-signature-verified" };
  for (const [status, changes, accepted] of [
    ["verified", {}, true], ["verified", { signature_state: "invalid" }, false],
    ["verified", { signature_state: { malformed: true } }, false], ["unavailable", {}, false],
  ]) {
    context.fetch = async url => ({ ok: true, json: async () => url.endsWith("catalog")
      ? { model_catalog_state: status, capsules: [{ ...model, ...changes }] } : { interfaces: [] } });
    await context.loadCatalogData();
    assert.equal(context.state.apps.length, accepted ? 1 : 0);
    if (accepted) assert.equal(context.detailPublisher(context.state.apps[0]), "Verified publisher");
    else assert.match(context.state.appLoadError, /verification is unavailable/);
  }
});

test("a signed model shows its own description and never Runtime's generic capsule text", () => {
  const context = publisherFixture();
  const model = { name: "fixture", source: "signed-model-catalog", role: "content", cid: `bafybei${"a".repeat(52)}`, content_size_bytes: 1024 };
  for (const [description, expected] of [
    ["Larger model for better answers.", "Larger model for better answers."],
    ["Capsule metadata available through Runtime.", "Language model for Assistant."],
    [undefined, "Language model for Assistant."],
  ]) assert.equal(context.capsuleToApp({ ...model, description }, new Map(), []).description, expected);
});

test("the catalog's protected-content policy decides whether Marketplace shows Media", async () => {
  const source = spoken(readFileSync(new URL("../scripts/fixtures/former-pages/marketplace/browser/marketplace.js", import.meta.url), "utf8"));
  for (const enabled of [false, true]) {
    const mediaNav = { hidden: false };
    const context = publisherFixture();
    context.state.destination = "media";
    context.document = { querySelectorAll: selector => selector === '[data-destination="media"]' ? [mediaNav] : [] };
    context.categories = [];
    context.selectDestination = id => { context.state.destination = context.normalizeDestination(id); };
    vm.runInContext(source.slice(source.indexOf("  function syncProtectedContent()"), source.indexOf("  function destinationTitle(")), context);
    context.fetch = async url => ({ ok: true, json: async () => url.endsWith("catalog")
      ? { model_catalog_state: "unconfigured", capsules: [], policy: { protected_content: enabled } } : { interfaces: [] } });
    await context.loadCatalogData();
    context.syncProtectedContent();
    assert.equal(mediaNav.hidden, !enabled);
    assert.equal(context.state.destination, enabled ? "media" : "discover");
  }
});

test("an older answer never replaces a newer one: apps, items, passes and web access", async () => {
  const source = spoken(readFileSync(new URL("../scripts/fixtures/former-pages/marketplace/browser/marketplace.js", import.meta.url), "utf8"));
  const context = publisherFixture();
  const asked = [], passes = new Map();
  const later = () => new Promise((resolve, reject) => asked.push({ resolve, reject }));
  Object.assign(context.state, { passes, webAccessSaves: 0, webAccess: null });
  Object.assign(context, {
    fetch: async url => url.endsWith("catalog") ? later().then(body => ({ ok: true, json: async () => body })) : { ok: true, json: async () => ({ interfaces: [] }) },
    postObjectProvider: later, parseRuntimeCustodyListings: listings => ({ listings, truncated: false, rejected: 0 }),
    readPass: later, asHome: () => ({}), paintPass() {}, webAccess: { load: later },
  });
  for (const name of ["loadMediaData", "lookAtPass", "readWebAccess"]) {
    const start = source.indexOf(`  async function ${name}(`);
    vm.runInContext(source.slice(start, source.indexOf("\n  }\n", start) + 5), context);
  }
  const { state } = context;
  const app = name => ({ capsules: [{ name, role: "app", launchable: true, launch_target: name }] });
  for (const [ask, older, newer, shown] of [
    [() => context.loadCatalogData(), app("old"), app("new"), () => [...state.apps.map(({ name, id }) => id || name), state.appLoadError].join()],
    [() => context.loadMediaData(), ["old"], ["new"], () => [...state.mediaListings, state.mediaLoadError].join()],
    [() => context.lookAtPass({ id: "a" }), { state: "old" }, { state: "new" }, () => passes.get("a").state],
    [() => context.readWebAccess(), "old", "new", () => state.webAccess],
  ]) {
    for (const end of ["resolve", "reject"]) {
      asked.length = 0;
      const first = ask(), second = ask();
      for (let turn = 0; asked.length < 2; turn += 1) { assert.ok(turn < 100); await null; }
      asked[1].resolve(newer);
      await second;
      const now = shown();
      assert.match(now, /new/);
      asked[0][end](end === "resolve" ? older : new Error("gone"));
      await first;
      assert.equal(shown(), now, `${ask}: ${end}`);
    }
    // The older one fails first: the newer list takes its error away.
    asked.length = 0;
    const first = ask(), second = ask();
    for (let turn = 0; asked.length < 2; turn += 1) { assert.ok(turn < 100); await null; }
    asked[0].reject(new Error("gone"));
    await first;
    asked[1].resolve(newer);
    await second;
    assert.match(shown(), /^new,?$/, `${ask}: an error of before stands beside the list`);
  }
});

test("when the page stops asking about a purchase, the details show what Home says now", async () => {
  const source = spoken(readFileSync(new URL("../scripts/fixtures/former-pages/marketplace/browser/marketplace.js", import.meta.url), "utf8"));
  const start = source.indexOf("  async function lookAtPass("), end = source.indexOf("  // The installation the open details show.", start);
  for (const last of [{ state: "refused", code: "unavailable", started: true }, { state: "waiting", stage: "access_evidence" }, { state: "unknown" }, "waits, then lost", null]) {
    let now = 0, limit, asked = 0, painted;
    const state = { passes: new Map(), passPresses: new Map() };
    const context = vm.createContext({ state, isOver, AbortSignal: { timeout: (ms) => (limit = { get aborted() { return now >= ms; } }) }, BUY_POLL_MS: 4000, BUY_POLL_BUDGET_MS: 900_000,
      pause: async (ms) => { now += ms; assert.ok(now <= 904_000, "the page asks without an end"); }, foundApp: () => ({ id: "a", name: "notes", needs: [] }), asHome: (more) => more, newest: () => () => true,
      missingServices: () => [], installOffer: async () => ({ done: true }), say: (key) => key,
      buyPass: async ({ signal }) => {
        asked += 1;
        if (last === "waits, then lost") {
          if (asked === 1) return { state: "waiting", stage: "purchase_approval" };
          throw new TypeError("gone");
        }
        if (last) return last;
        // Home stays silent until the page gives up.
        assert.equal(signal, limit);
        now = 900_000;
        throw new Error("aborted");
      }, readPass: async () => ({ state: "held" }),
      paintPass: (id) => { painted = passView({ pass: state.passes.get(id), press: state.passPresses.get(id) }); } });
    vm.runInContext(source.slice(start, end), context);
    await context.buyFoundPass("a", {});
    // Only an answer that Home waits is asked about again. A lost one may have been the end.
    assert.equal(asked, ["refused", "waiting"].includes(last?.state) ? 225 : last === "waits, then lost" ? 2 : 1);
    assert.deepEqual([painted.text, painted.button], ["You have the pass for this app.", ""], JSON.stringify(last));
  }
});

test("until Home says how a purchase ended, nothing leads to Buy again", async () => {
  const source = spoken(readFileSync(new URL("../scripts/fixtures/former-pages/marketplace/browser/marketplace.js", import.meta.url), "utf8"));
  const cut = (from, to) => source.slice(source.indexOf(from), source.indexOf(to, source.indexOf(from)));
  const offered = { state: "offered", chain: "Base", offers: [{ price: "0x1", pay_token: "x" }] };
  for (const last of [{ state: "waiting", stage: "access_evidence" }, { state: "unknown" }, { state: "refused", code: "maybe_sent", message: "Look in your wallet." }]) {
    let now = 0;
    const looks = [], app = { id: "a" };
    const state = { passes: new Map([["a", offered]]), passPresses: new Map() };
    const shown = () => passView({ pass: state.passes.get("a"), press: state.passPresses.get("a") });
    const none = (when) => assert.deepEqual([shown().offers, shown().button === "continue"], [[], false], `${last.state}, ${when}: ${shown().text}`);
    const context = vm.createContext({ state, isOver, AbortSignal: { timeout: (ms) => ({ get aborted() { return now >= ms; } }) }, BUY_POLL_MS: 4000, BUY_POLL_BUDGET_MS: 900_000,
      pause: async (ms) => { now += ms; assert.ok(now <= 900_000); }, foundApp: () => app, asHome: (more) => more, paintPass() {},
      missingServices: () => [], installOffer: async () => ({ done: true }), say: (key) => key,
      readPass: () => new Promise((resolve) => looks.push(resolve)), buyPass: async () => {
        // The person closed and opened the details while Home was asked.
        if (!looks.length) context.lookAtPass(app);
        return last;
      } });
    vm.runInContext(cut("  async function lookAtPass(", "  // The installation the open details show.") + cut("  function newest(", "  async function loadMediaData("), context);
    const bought = context.buyFoundPass("a", {});
    for (let turn = 0; looks.length < 2; turn += 1) { assert.ok(turn < 5000); await null; }
    none("the page asks how it ended");
    looks[0](offered);
    await new Promise(setImmediate);
    none("an answer from before the end");
    // The details are closed and opened again.
    if (isOver(state.passPresses.get("a")?.answer)) state.passPresses.delete("a");
    const again = context.lookAtPass(app);
    none("opened again");
    looks[1](offered);
    await bought;
    none("the look of before");
    looks[2]({ state: "held" });
    await again;
    assert.equal(shown().text, "You have the pass for this app.");
  }
});

const cutFrom = (source, from) => source.slice(source.indexOf(from), source.indexOf("\n  }\n", source.indexOf(from)) + 5);

test("the next look shows Open when the installed app's helper starts", async () => {
  const source = spoken(readFileSync(new URL("../scripts/fixtures/former-pages/marketplace/browser/marketplace.js", import.meta.url), "utf8"));
  const helper = { id: "notes", cid: "1", state: "Waiting" };
  const state = { services: [helper], apps: [{ id: "reader", launchable: false }] };
  const market = { apps: [], services: [{ ...helper, state: "It runs." }], webspaces: [], looking: false };
  let reads = 0;
  const screens = [];
  const context = vm.createContext({
    state, shownFound: "", asHome: () => ({}), readMarket: async () => market,
    loadCatalogData: async () => {
      reads++;
      state.apps = [{ id: "reader", launchable: market.services[0].state === "It runs." }];
    },
    render: () => screens.push(context.actionButton(state.apps[0])),
    checkShownFound() {}, escapeAttr: String,
  });
  vm.runInContext(cutFrom(source, "  function newest(") + cutFrom(source, "  async function loadFoundApps(")
    + cutFrom(source, "  function actionButton("), context);
  await context.loadFoundApps();
  assert.match(screens.at(-1), /data-action="open"/);
  await context.loadFoundApps();
  assert.equal(reads, 1);
  market.services = [helper];
  await context.loadFoundApps();
  assert.equal(screens.at(-1), "");
  assert.equal(reads, 2);
});

async function buyAsHelperDisappears(answer, pass) {
  const source = spoken(readFileSync(new URL("../scripts/fixtures/former-pages/marketplace/browser/marketplace.js", import.meta.url), "utf8"));
  const app = { name: "notes", bundle_cid: "notes", announcement: {}, access: {}, needs: [{ service: "weather", word: "weather" }] };
  const helper = { name: "weather", bundle_cid: "weather", announcement: { name: "weather" }, service: { name: "weather" } };
  const state = { foundApps: foundApps({ capsules: [app, helper] }), passes: new Map(), passPresses: new Map() };
  const { id } = state.foundApps[0];
  const offered = { state: "offered", offers: [{ price: "0x1", pay_token: "x" }] };
  let details, toast, settle, current = offered;
  const payment = new Promise(resolve => { settle = resolve; });
  const started = Promise.withResolvers();
  const calls = [];
  const context = vm.createContext({
    state, isOver, passView, foundAction, AbortSignal, BUY_POLL_BUDGET_MS: 900_000, homeToken: "fixture",
    missingServices, installFoundApp, sheetStands: () => true, redrawing: false,
    fetch: async (url, options) => {
      calls.push([url, options.method, JSON.parse(options.body)]);
      return { ok: true, json: async () => ({}) };
    },
    newest: () => () => true, buyPass: () => { started.resolve(); return payment; },
    readMarket: async () => ({ apps: foundApps({ capsules: [app] }) }),
    render() {}, readPass: async () => current, passSection: () => "",
    els: { detailContent: { querySelector: () => details.body.includes("found-pass") ? {} : null } },
    FOUND_ICON: {}, appIconHtml: () => "", aboutSection: String, requestSection: (_, rows) => rows.join(" "),
    whatYouGet: () => [], escapeAttr: String, activateDetail() {}, renderDetail: view => { details = view; },
    showToast: message => { toast = message; }, detailPreviousFocus: null,
  });
  vm.runInContext(source.slice(source.indexOf("  function asHome("), source.indexOf("  // The installation the open details show."))
    + source.slice(source.indexOf("  function foundButton("), source.indexOf("  function passSection("))
    + cutFrom(source, "  async function attempt(")
    + cutFrom(source, "  function paintPass(") + cutFrom(source, "  function neededService(")
    + cutFrom(source, "  function redrawDetail("), context);
  context.showFoundDetail(id);
  assert.match(details.actions, /install-found/);
  const buying = context.buyFoundPass(id, offered.offers[0]);
  // The offer disappears while payment is pending, after the service arrived.
  await Promise.race([started.promise, buying.then(() => assert.fail("Buy ended before payment"))]);
  assert.deepEqual(calls, [["/api/apps/marketplace/capsules/install", "POST", helper.announcement]]);
  await context.loadFoundApps();
  assert.match(details.body, /found-pass/);
  current = pass ?? offered;
  settle(answer instanceof Error ? Promise.reject(answer) : answer);
  await buying;
  assert.equal(calls.length, 1, "the app stays uninstalled after its helper disappears");
  assert.equal(details.actions, "");
  assert.doesNotMatch(details.body, /found-pass/);
  assert.match(details.body, /Nobody offers it now/);
  return toast;
}

test("a helper that disappears during Buy leaves the open details with a reason and no Install", async () => {
  const toast = await buyAsHelperDisappears({ state: "held" });
  assert.match(toast, /Nobody offers it now/);
});

test("when a helper disappears during Buy, the person still sees why payment stopped", async () => {
  for (const [code, reason] of [
    ["maybe_sent", /Look in your wallet/],
    ["chain_refused", /The price was not paid. The fee was/],
    ["not_enough_money", /Your wallet has less than the price and the fee/],
    ["declined", /You declined this in your wallet/],
    ["approval_expired", /This request expired/],
  ]) {
    assert.match(await buyAsHelperDisappears({ state: "refused", code, message: "Look in your wallet." }), reason, code);
  }
});

test("when a helper disappears and Buy loses its reply, the person sees what Home recorded", async () => {
  assert.match(await buyAsHelperDisappears({ state: "unknown" }, { state: "held" }), /You have the pass for this app/);
  assert.match(await buyAsHelperDisappears(new DOMException("Timeout", "TimeoutError"),
    { state: "buying", mine: true, paid: true }), /Your payment is confirmed\. Home is checking for your pass\./);
  assert.match(await buyAsHelperDisappears({ state: "unknown" }), /Home’s answer did not arrive/);
});

const LOST = [async () => { throw new TypeError("gone"); }, async () => ({ ok: true, json: async () => { throw new SyntaxError("cut off"); } })];

test("a lost answer to Buy sends no second Buy: the page shows what Home says now, and a person presses", async () => {
  const source = spoken(readFileSync(new URL("../scripts/fixtures/former-pages/marketplace/browser/marketplace.js", import.meta.url), "utf8"));
  const says = (stage, resumable) => async () => ({ ok: true, json: async () => ({ status: "error",
    buy_progress: { schema: BUY_PROGRESS_SCHEMA_V1, stage, resumable, awaits_person: resumable } }) });
  for (const lost of LOST) {
    for (const [name, buy, pending] of [
      ["buyMedia", (context) => context.buyMedia("mint"), "pendingMediaBuys"],
      ["buyOffer", (context) => context.buyOffer({ item: {} }, {}), "pendingOfferBuys"],
    ]) {
      const sent = [], said = [], answers = [says("purchase_approval", true), lost, says("declined", false)];
      let looks = 0;
      const context = vm.createContext({ [pending]: new Map(), RUNTIME_CUSTODY_MINT_ID: /mint/, BUY_POLL_BUDGET_MS: 900_000, BUY_POLL_MS: 4000,
        LOST: "lost ", LOST_OFFER_COPY: "lost", DECLINED_COPY: "declined",
        homeToken: "t", recordedOfferAttempts: new Map(), showToast: (text) => said.push(text), render() {}, renderOfferSheetIfShowing() {},
        loadMediaData: async () => { looks += 1; }, offerPurchaseKey: () => "mint", offerItemPurchaseInProgress: () => null, buyOfferRequestBody: () => ({ first: true }),
        setBuyState: (id, outcome) => context[pending].set(id, outcome), buyOutcomeFromAnswer, parseBuyOfferAnswer, buyRefusalCopy: () => "", publicError: (_, text) => text,
        providerErrorMessage: () => "", fetch: (_, init) => { sent.push(init.body); return answers.shift()(); }, pause: async () => {} });
      vm.runInContext(["async function postObjectProvider(", "function providerFailure(", `async function ${name}(`].map((from) => cutFrom(source, from)).join("\n"), context);
      await buy(context);
      assert.equal(sent.length, 2, `${name}: the purchase that waited is asked about, the lost one is not sent again`);
      assert.equal(said.length, 1);
      assert.doesNotMatch(said[0], /Bought|did not finish/);
      if (name === "buyMedia") {
        assert.deepEqual([looks, context[pending].size], [1, 0], "Home's list says how the purchase stands");
      } else {
        const { paused, lost: open } = context[pending].get("mint");
        assert.deepEqual([paused, open], [true, true], "the purchase is neither over nor running");
        await buy(context);
        assert.equal(sent[2], sent[0], "only the press sends the same request again");
        assert.equal(context[pending].size, 0);
      }
    }
  }
});

test("a lost answer about a copy or a listing is told as neither done nor failed", async () => {
  const source = spoken(readFileSync(new URL("../scripts/fixtures/former-pages/marketplace/browser/marketplace.js", import.meta.url), "utf8"));
  const words = ["  const LOST =", "  const LOST_COPY_COPY ="].map((from) => source.slice(source.indexOf(from), source.indexOf("\n", source.indexOf(from))));
  const refused = async () => ({ ok: true, json: async () => ({ status: "error", code: "no_access", message: "no" }) });
  for (const [name, ask, bad] of [
    ["downloadOwnedCopy", (context) => context.downloadOwnedCopy("mint"), DOWNLOAD_NO_ACCESS_COPY],
    ["downloadMarketCopy", (context) => context.downloadMarketCopy({}), DOWNLOAD_NO_ACCESS_COPY],
    ["importListing", (context) => context.importListing("elastos://x"), "refused"],
  ]) {
    for (const answer of [...LOST, refused]) {
      const said = [];
      let looks = 0;
      const input = { value: "typed" };
      const context = vm.createContext({ pendingDownloads: new Set(), pendingMarketDownloads: new Set(), RUNTIME_CUSTODY_MINT_ID: /mint/, homeToken: "t", state: {},
        DOWNLOAD_SAVED_COPY: "saved", downloadRefusalCopy, showToast: (text) => said.push(text), render() {}, renderOfferSheetIfShowing() {},
        catalogLedgerKey: () => "k", marketItemClaim: (item) => item, offerSheetShowingItem: () => false, loadMediaData: async () => { looks += 1; },
        els: { importInput: input, importSubmit: { setAttribute() {}, removeAttribute() {} } }, importInFlight: false, marketReadSlots: { pause() {}, resume() {} },
        marketListingStartFromInput: (token_uri) => ({ token_uri }), readMarketListing: async () => ({ legacy: true }), legacyListingUriFromLink: (link) => link,
        providerErrorMessage: () => "refused", publicError: (text) => text, crypto: {}, fetch: answer });
      vm.runInContext([...words, ...["async function postObjectProvider(", "function providerFailure(", `async function ${name}(`].map((from) => cutFrom(source, from))].join("\n"), context);
      await ask(context);
      assert.equal(said.length, 1);
      if (answer === refused) {
        assert.equal(said[0], bad, name);
      } else if (name === "importListing") {
        assert.match(said[0], /did not arrive\. Your items show/);
        assert.deepEqual([input.value, looks], ["typed", 1]);
      } else {
        assert.match(said[0], /did not arrive\. Library shows/, name);
      }
    }
  }
});

test("a list whose answer broke off is an error, never an empty list", async () => {
  const source = spoken(readFileSync(new URL("../scripts/fixtures/former-pages/marketplace/browser/marketplace.js", import.meta.url), "utf8"));
  const context = publisherFixture();
  const { state } = context;
  context.catalogErrorMessage = () => "could not be loaded";
  const broken = async () => { throw new SyntaxError("cut off"); };
  const app = { capsules: [{ name: "notes", role: "app", launchable: true, launch_target: "notes" }] };
  for (const cut of ["catalog", "interfaces"]) {
    let fail;
    const older = new Promise((_, reject) => { fail = reject; });
    context.fetch = () => older;
    const first = context.loadCatalogData();
    context.fetch = async (url) => ({ ok: true, json: url.endsWith(cut) ? broken : async () => (cut === "catalog" ? { interfaces: [] } : app) });
    const second = context.loadCatalogData();
    fail(new Error("gone"));
    await Promise.all([first, second]);
    assert.equal(state.appLoadError, "could not be loaded", `${cut}: the page says that nothing is installed`);
    context.fetch = async (url) => ({ ok: true, json: async () => (url.endsWith("catalog") ? { capsules: [] } : { interfaces: [] }) });
    await context.loadCatalogData();
    assert.equal(state.appLoadError, null, "a list that is really empty is no error");
  }
  Object.assign(context, { fetchWithTimeout: async () => ({ ok: true, json: broken }), renderSurfaceState() {}, readWebAccess: async () => {}, loadShopAccess: async () => {},
    render() {} });
  for (const name of ["readCatalogOnce", "loadShopsData"]) {
    const start = source.indexOf(`  async function ${name}(`);
    vm.runInContext(source.slice(start, source.indexOf("\n  }\n", start) + 5), context);
  }
  assert.equal(await context.readCatalogOnce(() => true), false, "the market is not empty, it was not read");
  await context.loadShopsData();
  assert.equal(state.shopsLoadError, "could not be loaded");
});

test("Continue goes on with the purchase Home already kept, and starts none", async () => {
  const source = spoken(readFileSync(new URL("../scripts/fixtures/former-pages/marketplace/browser/marketplace.js", import.meta.url), "utf8"));
  const start = source.indexOf("  async function buyFoundPass(");
  const fn = source.slice(start, source.indexOf("\n  // The installation the open details show.", start));
  const offer = { seller: "0x1", price: "0x1", pay_token: "0x0" };
  const asked = [];
  const state = { passPresses: new Map(), passes: new Map() };
  const context = vm.createContext({
    state, isOver: (answer) => ["held", "refused"].includes(answer?.state), paintPass() {},
    AbortSignal, BUY_POLL_BUDGET_MS: 60_000, BUY_POLL_MS: 1, missingServices, foundApp: () => ({ id: "app", needs: [] }),
    asHome: (asked) => asked, buyPass: async (asked_) => { asked.push(asked_.goOn); return { state: "held" }; },
    newest: () => () => {}, installFound: async () => {}, hasCopies: () => false, lookAtPass: async () => {},
    say: (text) => text, showToast() {}, publisherAnswer: async () => "approved", pause: async () => {},
  });
  vm.runInContext(fn, context);
  state.passes.set("app", { state: "buying", offer });
  await context.buyFoundPass("app", offer);
  assert.deepEqual(asked, [true]);
  asked.length = 0;
  state.passPresses.clear();
  state.passes.set("app", { state: "offered", offers: [offer] });
  await context.buyFoundPass("app", offer);
  assert.deepEqual(asked, [false]);
});
