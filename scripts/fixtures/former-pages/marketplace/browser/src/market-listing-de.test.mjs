import assert from "node:assert/strict";
import test from "node:test";

import "../words.js";

globalThis.elastosWords.set("de");

const { parseBuyOfferAnswer } = await import("./market-listing.js");

test("a German page still reads Runtime's English unavailable purchase as unavailable", () => {
  assert.equal(globalThis.elastosWords.language(), "de");
  assert.equal(
    say("marketplace.runtime_custody_purchase_is_unavailable"),
    "Der Kauf mit Verwahrung ist nicht verfügbar",
  );
  assert.deepEqual(
    parseBuyOfferAnswer({
      status: "error",
      code: "library_error",
      message: "Runtime custody purchase is unavailable",
    }),
    { kind: "unavailable" },
  );
});
