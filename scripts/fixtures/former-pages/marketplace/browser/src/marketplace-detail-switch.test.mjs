import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { spoken } from "../../../../../words.mjs";

const PAGE = new URL("../marketplace.js", import.meta.url);

function body(name) {
  const source = spoken(readFileSync(PAGE, "utf8"));
  const start = source.indexOf(`function ${name}(`);
  assert.ok(start >= 0, name);
  return source.slice(start, source.indexOf("\n  }\n", start) + 4);
}

test("opening an offer sheet stops the previous model controller", () => {
  const open = body("openOfferSheet");
  assert.match(open, /detailModels\?\.destroy\(\)/);
  assert.match(open, /detailModels = null/);
});

test("opening model details drops the previous offer sheet", () => {
  const show = body("showAppDetail");
  assert.match(show, /currentOfferListing = null/);
});

// Every function that fills the one dialog, run with what the page had before.
// What belongs to the previous content is gone: a late answer about it (a
// purchase, a pass, a model) can neither paint over nor close what is open now.
const LISTING = { mintId: "m1", accessState: "available", displayName: "Film", price: "1", quantity: "1",
  tokenId: "0x1", sellerAddress: "0xabc", mimeType: "video/mp4", listingUri: "elastos://x", item: {}, asset: { uri: "elastos://x" } };
const OPENERS = {
  renderDetail: "renderDetail({ icon: '', title: 'App', developer: '', badges: '', body: '' })",
  showBuyConfirmation: "showBuyConfirmation('m1')",
  showShareListing: "listing.accessState = 'creator'; showShareListing('m1')",
  openOfferSheet: "openOfferSheet(listing)",
  closeDetail: "closeDetail()",
};

for (const [name, call] of Object.entries(OPENERS)) {
  test(`${name} leaves nothing of the previous content of the dialog`, () => {
    const result = new Function("listing", `
      let stopped = 0;
      let detailModels = { destroy() { stopped += 1; } };
      let shownFound = "found:app";
      let detailPreviousFocus = null;
      const before = { item: { old: true } };
      let currentOfferListing = before;
      let currentOfferSheetProperties = true;
      const state = { mediaListings: [listing] };
      const pendingMediaBuys = new Map(), pendingOfferBuys = new Map(), recordedOfferAttempts = new Map();
      const document = { activeElement: null, contains: () => false };
      const node = { innerHTML: "", querySelector: () => ({ focus() {}, select() {} }), contains: () => false };
      const els = { detailContent: node, detailModal: { classList: { add() {}, remove() {} } } };
      const icons = { close: "" };
      const say = () => "", text = () => "";
      const escapeHtml = text, escapeAttr = text, outsideNameHtml = text, mediaKindWord = text, abbreviateAddress = text,
        uint256Decimal = text, mediaSubtitle = text, availabilitySummary = text, offerPurchaseKey = () => "key", marketItemKey = text;
      const formatMoney = () => ({ value: "1", unit: "ETH", title: "1" });
      const bindAppActions = () => {}, closeCardMenus = () => {}, cardMenuTrigger = () => null, renderOfferSheetContent = () => {};
      ${body("dropShownDetail")}
      ${body(name)}
      ${call};
      return { stopped, detailModels, shownFound, oldOffer: currentOfferListing === before, currentOfferSheetProperties };
    `)({ ...LISTING });
    assert.deepEqual(result, { stopped: 1, detailModels: null, shownFound: "", oldOffer: false, currentOfferSheetProperties: false });
  });
}
