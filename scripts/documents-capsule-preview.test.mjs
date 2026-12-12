import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

// The signed viewer, nested path, and traversal checks now run against the
// HTTP router in init_content_previews_with_a_signed_name_based_viewer.
test("Documents previews use a read-only page without a browser app", () => {
  const page = readFileSync(new URL("../elastos/crates/elastos-server/src/documents-static.html", import.meta.url), "utf8");
  assert.match(page, /<article>\s*{{content}}\s*<\/article>/);
  assert.match(page, /default-src 'none'; base-uri 'none'; form-action 'none'/);
  assert.doesNotMatch(page, /<script\b|<form\b|\bon[a-z]+\s*=|\b(?:src|href|contenteditable)\s*=/i);
});
