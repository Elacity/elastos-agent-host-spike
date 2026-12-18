import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";
import { validateProductWording } from "./check-product-data.mjs";

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const matrixPath = resolve(repoRoot, "docs/V3_TRUTH_IN_LABELING.md");
const readmePath = resolve(repoRoot, "docs/README.md");

const REQUIRED_DOMAIN_IDS = Object.freeze([
  "TIL-01",
  "TIL-02",
  "TIL-03",
  "TIL-04",
  "TIL-05",
  "TIL-06",
  "TIL-07",
  "TIL-08",
  "TIL-09",
  "TIL-10",
  "TIL-11",
]);

const REQUIRED_HEADERS = Object.freeze([
  "ID",
  "Area",
  "Status",
  "Shipped in v3.0 (proved)",
  "Follows in v3.1 (not in v3.0)",
  "Proof paths & commands",
]);

const ALLOWED_STATUSES = Object.freeze([
  "shipped-v3.0",
  "partial-v3.0-continued-v3.1",
  "planned-v3.1",
  "pending-v3.0-check",
]);

function parseMatrixRows(source) {
  const lines = source.split(/\r?\n/);
  const headerIndex = lines.findIndex((line) => {
    if (!line.startsWith("|")) return false;
    const cells = line.split("|").slice(1, -1).map((cell) => cell.trim());
    return REQUIRED_HEADERS.every((header, index) => cells[index] === header);
  });
  assert.notEqual(headerIndex, -1, "matrix table must use the exact required column headers");
  assert.ok(lines[headerIndex + 1]?.startsWith("|"), "matrix table must include a separator row");
  const rows = [];
  for (let index = headerIndex + 2; index < lines.length; index += 1) {
    const line = lines[index];
    if (!line.startsWith("|")) break;
    const cells = line.split("|").slice(1, -1).map((cell) => cell.trim());
    assert.equal(cells.length, REQUIRED_HEADERS.length, `row ${index + 1}: column count`);
    rows.push({
      id: cells[0],
      area: cells[1],
      status: cells[2],
      shipped: cells[3],
      follows: cells[4],
      proof: cells[5],
    });
  }
  return rows;
}

test("docs/V3_TRUTH_IN_LABELING.md exists and is linked from docs/README.md", () => {
  assert.equal(existsSync(matrixPath), true, "docs/V3_TRUTH_IN_LABELING.md must exist");
  const readme = readFileSync(readmePath, "utf8");
  assert.match(
    readme,
    /\[([^\]]+)\]\(V3_TRUTH_IN_LABELING\.md\)/,
    "docs/README.md must link V3_TRUTH_IN_LABELING.md under Operations and verification",
  );
});

test("truth-in-labeling matrix covers eleven domains with exact columns and statuses", () => {
  assert.equal(existsSync(matrixPath), true, "docs/V3_TRUTH_IN_LABELING.md must exist");
  const source = readFileSync(matrixPath, "utf8");
  const rows = parseMatrixRows(source);
  assert.equal(rows.length, REQUIRED_DOMAIN_IDS.length, "matrix must list all eleven domain rows");
  assert.deepEqual(
    rows.map((row) => row.id),
    [...REQUIRED_DOMAIN_IDS],
    "matrix domain IDs must match the required set in order",
  );
  for (const row of rows) {
    assert.ok(row.area.length > 0, `${row.id}: Area must be non-empty`);
    assert.ok(ALLOWED_STATUSES.includes(row.status), `${row.id}: status ${row.status}`);
    assert.ok(row.shipped.length > 0, `${row.id}: Shipped in v3.0 column must be non-empty`);
    assert.ok(row.follows.length > 0, `${row.id}: Follows in v3.1 column must be non-empty`);
    assert.ok(row.proof.length > 0, `${row.id}: Proof paths & commands must be non-empty`);
  }
});

test("truth-in-labeling matrix passes product wording checks", () => {
  assert.equal(existsSync(matrixPath), true, "docs/V3_TRUTH_IN_LABELING.md must exist");
  validateProductWording(repoRoot);
});
