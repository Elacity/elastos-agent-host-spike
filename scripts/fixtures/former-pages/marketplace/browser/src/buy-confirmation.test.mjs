import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { spoken } from "../../../../../words.mjs";

const PAGE = new URL("../marketplace.js", import.meta.url);

test("buy confirmation names the pay token and seller correctly", () => {
  const source = spoken(readFileSync(PAGE, "utf8"));
  const block = source.slice(
    source.indexOf("function showBuyConfirmation(mintId)"),
    source.indexOf("bindAppActions(els.detailContent);", source.indexOf("function showBuyConfirmation(mintId)")),
  );
  assert.match(block, /money\.title/, "price line must use the full token identity from formatMoney");
  assert.match(block, /\$\{row\("Coin", listing\.payToken\)\}/);
  assert.match(block, /\$\{row\("Seller", listing\.sellerAddress\)\}/);
  assert.match(block, /row\("Operative", operative\)/);
  assert.match(block, /\$\{row\("Token ID", /);
  assert.doesNotMatch(
    block,
    /row\("Operative", [^)]*sellerAddress/,
    "sellerAddress must not be labeled Operative",
  );
});