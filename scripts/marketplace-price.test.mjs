// Three dollars are three dollars: the purchase sheet says the price as the
// card does, the exact coin below it, and who sells. The page's own functions
// and styles run in a real browser; the listing is invented.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";

const read = (path) => readFileSync(new URL(`../scripts/fixtures/former-pages/marketplace/browser/${path}`, import.meta.url), "utf8");
const source = read("marketplace.js");
const named = (name) => {
  const start = source.indexOf(`\n  function ${name}(`);
  assert.ok(start >= 0, name);
  return source.slice(start, source.indexOf("\n  }\n", start) + 5);
};
const marks = source.slice(source.indexOf("  const CURRENCY_MARKS"), source.indexOf("  };", source.indexOf("  const CURRENCY_MARKS")) + 5);
const coin = `0x${"1".repeat(40)}`;
const seller = `0x${"2".repeat(40)}`;
const listing = (price, extra = {}) => ({ mintId: "film", accessState: "available", displayName: "The long way north", price, quantity: "0x4",
  payToken: coin, sellerAddress: seller, mimeType: "video/mp4", codecs: "avc1.640028",
  availability: { kind: "replicas", observedReplicas: 3, requiredReplicas: 3 }, ...extra });

test("the purchase sheet says the card's price, the exact coin and the seller, and opens on Cancel", { timeout: 90_000 }, async (t) => {
  const { chromium } = await importProductSmokePlaywright();
  const browser = await chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());
  for (const viewport of [{ width: 1040, height: 720 }, { width: 390, height: 732 }]) {
    const page = await browser.newPage({ viewport });
    await page.setContent(`<style>${read("elastos-ui.css")}${read("marketplace.css")}</style>
      <button id="card">Buy</button><div class="modal-overlay" id="detail-modal" role="dialog" aria-modal="true"><div class="modal" id="detail-content"></div></div>`);
    await page.addScriptTag({ content: read("words.js") });
    await page.addScriptTag({ content: `
      const escapeHtml = (value) => String(value ?? "").replace(/[&<>"']/g, (sign) => "&#" + sign.charCodeAt(0) + ";");
      const escapeAttr = escapeHtml, outsideNameHtml = escapeHtml;
      const uint256Decimal = (value) => BigInt(value).toString(10);
      const NATIVE_PAY_TOKEN = "0x${"0".repeat(40)}";
      const icons = { close: "×", check: "✓" }, state = { mediaListings: [] }, pendingMediaBuys = new Map();
      const payTokens = new Map([["${coin}", { symbol: "USDC", decimals: 6 }]]);
      const els = { detailContent: document.querySelector("#detail-content"), detailModal: document.querySelector("#detail-modal") };
      const bindAppActions = () => {}, ownedLabel = () => "";
      let detailPreviousFocus = null, detailModels = null, shownFound = "", currentOfferListing = null, currentOfferSheetProperties = false;
      ${marks}
      ${["compactUnits", "superscript", "shiftDecimal", "readableAmount", "subscript", "trimZeros", "formatMoney", "priceBlock", "abbreviateAddress",
    "availabilitySummary", "mediaSubtitle", "mediaKindWord", "dropShownDetail", "showBuyConfirmation"].map(named).join("\n")}
      window.show = (listing) => {
        state.mediaListings = [listing];
        document.querySelector("#card").innerHTML = priceBlock(listing, "default");
        showBuyConfirmation(listing.mintId);
        return { card: document.querySelector("#card").innerText.trim(), sheet: els.detailContent.innerText,
          focus: document.activeElement.textContent.trim(), buy: els.detailContent.querySelector('[data-action="confirm-buy"]').textContent.trim(),
          fits: els.detailContent.scrollWidth <= els.detailContent.clientWidth };
      };` });

    const film = await page.evaluate((item) => window.show(item), listing("0x2dc6c0"));
    assert.equal(film.card, "$3");
    assert.match(film.sheet, /Price, once\s+\$3\n/);
    assert.match(film.sheet, /Exactly\s+3 USDC/);
    assert.match(film.sheet, /Sold by\s+0x222222\.\.\.222222/);
    assert.match(film.sheet, /One, of 4 still listed/);
    assert.equal(film.buy, "Buy for $3");
    assert.equal(film.focus, "Cancel", "a second Enter spends nothing");
    assert.ok(film.fits);
    assert.doesNotMatch(film.sheet, /base units|avc1|network|internet/i);

    // One press later everything that stood there before, in full.
    const summary = page.locator("summary", { hasText: "All details" });
    await summary.focus();
    await page.keyboard.press("Enter");
    const details = await page.locator("details").innerText();
    for (const part of [seller, coin, "3000000 base units", "avc1.640028", "3/3 custody Homes checked"]) assert.ok(details.includes(part), part);

    // A coin this Home does not know is not turned into a price in words.
    const unknown = await page.evaluate((item) => window.show(item), listing("0x2dc6c0", { payToken: `0x${"9".repeat(40)}` }));
    assert.ok(unknown.sheet.includes(`3000000 base units of 0x${"9".repeat(40)}`), unknown.sheet);
    assert.equal(unknown.buy, "Buy");
    assert.ok(unknown.fits);
    // No digit is lost on a small price.
    const small = await page.evaluate((item) => window.show(item), listing("0x7b"));
    assert.equal(small.card, "$0.0₃123");
    assert.match(small.sheet, /\$0\.0₃123[\s\S]*0\.000123 USDC/);
    await page.close();
  }
});
