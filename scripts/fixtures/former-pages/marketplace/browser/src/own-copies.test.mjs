import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";
import vm from "node:vm";
import "../yes-no-sheet.js";

const { LOANS, allowedWords, askHome, copiesHtml, copyDetail, offerOf, offerStep, stateOf } = await import("./own-copies.js");

const copy = { edition: "owned-copies-test:0xab:1", number: 3 };
const row = (more) => ({ copy, title: "Four seasons", copies: 10, ...more });
const may = { give: true, lend_days: 7, sell: true, maker_share: 5 };
const own = (more) => row({ may, lent: null, offered: null, owners: [{ name: "Ada", since: 1700000000 }, { name: "you", since: 1700000100 }], ...more });
const plain = (html) => html.replace(/<[^>]*>/g, " ").replace(/&#39;/g, "'").replace(/\s+/g, " ").trim();
const empty = { coins: 100, yours: [], borrowed: [], offers: [], editions: [], people: [] };
const people = [{ id: "did:key:zBen", name: "Ben" }];

test("Your copies replaces the old page, retries a failed import and only reads while selected", async () => {
  const source = readFileSync(new URL("../marketplace.js", import.meta.url), "utf8");
  const section = (from, to) => {
    const start = source.indexOf(from);
    const end = source.indexOf(to, start);
    assert.ok(start >= 0 && end > start, from);
    return source.slice(start, end);
  };
  const imports = [], bound = [];
  let reads = 0;
  const storeSections = { innerHTML: "old cards", classList: { remove() {} } };
  const els = { storeSections, detailContent: {}, storeTitle: {}, storeMain: { classList: { toggle() {} } },
    mediaHead: { classList: { toggle() {} } } };
  const page = vm.createContext({
    els, state: { ownedCopies: true, search: "book" }, categories: [], say: globalThis.say,
    document: { querySelectorAll: () => [] }, syncMediaTabSelection() {}, syncMediaChrome() {},
    surfaceState: () => ({}), renderSurfaceState: () => false, bindAppActions() {},
    renderSections: () => page.drawSections(), renderDiscoverSections() { storeSections.innerHTML = "Discover"; },
    loadModule(url) {
      const pending = Promise.withResolvers();
      imports.push({ url, ...pending });
      return pending.promise;
    },
  });
  vm.runInContext([
    section("let ownCopies =", "  boot();").replace("import(", "loadModule("),
    section("function normalizeDestination(", "function normalizeMediaTab("),
    section("function drawSections(", "function renderDiscoverSections("),
  ].join("\n"), page);
  assert.equal(imports.length, 0);
  page.selectDestination("copies");
  assert.match(storeSections.innerHTML, /Home looks for your copies/);
  page.selectDestination("copies");
  assert.equal(imports.length, 1);
  assert.equal(imports[0].url, "./src/own-copies.js");
  imports[0].reject(new Error("offline"));
  await new Promise(setImmediate);
  assert.match(storeSections.innerHTML, /Try again/);
  assert.match(storeSections.innerHTML, /<button [^>]*data-action="see-all" data-destination="copies">Retry<\/button>/);
  page.selectDestination("copies");
  assert.equal(imports.length, 2);
  assert.notEqual(imports[1].url, imports[0].url, "a failed module URL can be cached");
  page.selectDestination("discover");
  imports[1].resolve({ createOwnCopies: () => ({
    load() { reads++; }, bind(root) { bound.push(root); }, html: (search) => "Copies: " + search,
  }) });
  await new Promise(setImmediate);
  assert.equal(storeSections.innerHTML, "Discover");
  assert.equal(reads, 0);
  page.selectDestination("copies");
  assert.equal(storeSections.innerHTML, "Copies: book");
  assert.equal(reads, 1);
  assert.deepEqual(bound, [storeSections, els.detailContent]);
});

test("every copy says which one it is and what is so now", () => {
  const until = 1700003600;
  for (const [more, words] of [
    [{}, /^Yours$/],
    [{ lent: { to: "Ben", until } }, /^Lent to Ben until \S/],
    [{ offered: { to: "Ben", offer: { kind: "gift" } } }, /^Offered to Ben as a gift$/],
    [{ offered: { to: "Ben", offer: { kind: "loan", minutes: 1440 } } }, /^Offered to Ben for 1 day$/],
    [{ offered: { to: "Ben", offer: { kind: "loan", minutes: 17 } } }, /^Offered to Ben for 17 minutes$/],
    [{ offered: { to: null, offer: { kind: "sale", price: 1 } } }, /^For sale for 1 test coin$/],
    [{ offered: { to: "Ben", offer: { kind: "sale", price: 30 } } }, /^For sale for 30 test coins, to Ben$/],
  ]) assert.match(plain(stateOf(own(more))), words);
  const page = plain(copiesHtml({ ...empty, yours: [own()] }));
  assert.match(page, /You have 100 test coins\. They are for trying this out and are not money\./);
  assert.match(page, /Yours 3 Four seasons Copy 3 of 10\. Yours\. View/);
});

test("what others offer has the one button that says yes, and an offer to me comes first", () => {
  const offers = [
    row({ from: "Ada", for_you: false, offer: { kind: "sale", price: 30 } }),
    row({ from: "Ada", for_you: true, offer: { kind: "loan", minutes: 2 } }),
    row({ from: "Ada", for_you: true, offer: { kind: "gift" } }),
  ];
  assert.deepEqual(offers.map((it) => [plain(offerOf(it).words), offerOf(it).button]), [
    ["Sold by Ada", "Buy for 30 test coins"], ["A loan from Ada for 2 minutes", "Borrow it"], ["A gift from Ada", "Take it"]]);
  const html = copiesHtml({ ...empty, offers });
  const at = [...html.matchAll(/data-copies="take" data-list="offers" data-at="(\d)"/g)].map((found) => found[1]);
  assert.deepEqual(at, ["1", "2", "0"], "each button names its place in Home's own list");
  assert.ok(html.indexOf("For you") < html.indexOf("For sale"));
});

test("a search hides rows and keeps their places", () => {
  const yours = [own(), own({ title: "Dice cup", copy: { ...copy, number: 4 } })];
  const html = copiesHtml({ ...empty, yours }, "dice");
  assert.ok(html.includes('data-at="1"') && !html.includes("Four seasons"));
  assert.match(plain(copiesHtml({ ...empty, yours }, "none")), /No copy has this name\./);
  assert.match(plain(copiesHtml(empty)), /There are no numbered copies on this Home yet\./);
});

test("the details offer only what the maker allows, and only to somebody", () => {
  const kinds = (detail) => [...detail.body.matchAll(/<option value="(gift|loan|sale)"/g)].map((found) => found[1]);
  assert.deepEqual(kinds(copyDetail(own(), people)), ["gift", "loan", "sale"]);
  assert.deepEqual(kinds(copyDetail(own({ may: { ...may, give: false, lend_days: 0 } }), people)), ["sale"]);
  assert.deepEqual(kinds(copyDetail(own(), [])), ["sale"], "without anybody to choose, only a sale is left");
  const nobody = copyDetail(own({ may: { ...may, sell: false } }), []);
  assert.match(plain(nobody.body), /There is nobody to choose yet\. Add somebody in People first\./);
  const kept = copyDetail(own({ may: { give: false, lend_days: 0, sell: false, maker_share: 0 } }), people);
  assert.ok(!kept.body.includes("<form") && plain(kept.body).includes("Open it for as long as you own it"));
  // While it is lent or on offer there is no second offer.
  assert.ok(!copyDetail(own({ lent: { to: "Ben", until: 1700003600 } }), people).body.includes("<form"));
  const offered = copyDetail(own({ offered: { to: "Ben", offer: { kind: "gift" } } }), people).body;
  assert.ok(!offered.includes("<form") && offered.includes('data-copies="withdraw"'));
  const loans = [...copyDetail(own(), people).body.matchAll(/<option value="(\d+)"/g)].map((found) => Number(found[1]));
  assert.deepEqual(loans, LOANS.map(([minutes]) => minutes).filter((minutes) => minutes <= 7 * 1440));
  assert.match(plain(copyDetail(own(), people).body), /Its owners Ada ?, since .+ you ?, since /);
  assert.deepEqual(allowedWords(may).at(-1), "Sell it on. 5 percent of the price go to its maker.");
});

test("a form makes one whole step or none", () => {
  const to = "did:key:zBen";
  assert.deepEqual(offerStep(copy, { kind: "gift", to }), { step: "offer", copy, to, offer: { kind: "gift" } });
  assert.deepEqual(offerStep(copy, { kind: "loan", to, minutes: "60" }).offer, { kind: "loan", minutes: 60 });
  assert.deepEqual(offerStep(copy, { kind: "sale", to: "", price: "0" }), { step: "offer", copy, to: null, offer: { kind: "sale", price: 0 } });
  for (const bad of [{ kind: "gift", to: "" }, { kind: "loan", minutes: "60" }, { kind: "sale", price: "" }, { kind: "sale", price: "1.5" },
    { kind: "sale", price: "-1" }, { kind: "sale", price: "1000001" }, { kind: "sale" }, { kind: "other", to }, {}]) {
    assert.equal(offerStep(copy, bad), null, JSON.stringify(bad));
  }
});

test("a name from outside stays a name", () => {
  const evil = '<img src=x onerror=alert(1)>"‮';
  const view = { ...empty, yours: [own({ title: evil, lent: { to: evil, until: 1700003600 } })], people: [{ id: "did:key:zEve", name: evil }],
    borrowed: [row({ title: evil, from: evil, until: 1700003600 })], offers: [row({ title: evil, from: evil, for_you: true, offer: { kind: "gift" } })],
    editions: [{ edition: evil, title: evil, copies: 1, left: 1, price: 1, may, maker: evil }] };
  const pages = copiesHtml(view) + copyDetail(own({ owners: [{ name: evil, since: 1 }] }), view.people).body;
  assert.ok(!pages.includes("<img") && !pages.includes("‮"));
});

test("Home's answer is shown as it is, and no answer is no success", async () => {
  const sent = [];
  const answers = (ok, body) => async (path, options) => {
    sent.push([path, options.method || "GET", options.headers["x-elastos-home-token"], options.body]);
    return { ok, json: async () => { if (body === undefined) throw new Error("no JSON"); return body; } };
  };
  assert.deepEqual(await askHome({ fetch: answers(true, empty), token: "t" }), { view: empty });
  const step = { step: "return", copy };
  assert.deepEqual(await askHome({ fetch: answers(false, { code: "lent", message: "This copy is lent." }), token: "t", step }), { failed: "This copy is lent." });
  for (const [ok, body] of [[true, undefined], [false, undefined], [false, {}]]) {
    assert.match((await askHome({ fetch: answers(ok, body), token: "t", step })).failed, /^Home did not answer\. Nothing was changed\./);
  }
  assert.deepEqual(sent[0], ["/api/apps/marketplace/copies", "GET", "t", undefined]);
  assert.deepEqual(sent[1], ["/api/apps/marketplace/copies", "POST", "t", JSON.stringify(step)]);
});

test("no sentence uses a word that a person should not need", () => {
  const view = { ...empty, yours: [own(), own({ lent: { to: "Ben", until: 1700003600 } })], borrowed: [row({ from: "Ada", until: 1700003600 })],
    editions: [{ edition: copy.edition, title: "Four seasons", copies: 10, left: 7, price: 0, may, maker: "somebody with the key ab12" }] };
  const words = plain(copiesHtml(view)) + plain(copyDetail(own(), people).body);
  assert.doesNotMatch(words, /Internet|network|Carrier|\bDID\b|did:|NFT|token/i);
  assert.match(words, /Get a copy/);
});
