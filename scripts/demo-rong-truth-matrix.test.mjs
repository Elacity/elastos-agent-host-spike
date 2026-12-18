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

test("truth-in-labeling matrix aligns security-boundary rows with SECURITY.md and default Home scope", () => {
  assert.equal(existsSync(matrixPath), true, "docs/V3_TRUTH_IN_LABELING.md must exist");
  const source = readFileSync(matrixPath, "utf8");
  const byId = new Map(parseMatrixRows(source).map((row) => [row.id, row]));

  const til03 = byId.get("TIL-03");
  assert.ok(til03, "TIL-03 row must exist");
  assert.equal(
    til03.status,
    "partial-v3.0-continued-v3.1",
    "TIL-03 must not be shipped-v3.0 while S1 worker runs no guest",
  );
  assert.match(til03.shipped, /admitted bytes only/i, "TIL-03 must state S1 worker holds admitted bytes only");
  assert.match(til03.shipped, /in-process/i, "TIL-03 must state Components execute in-process in Runtime");
  assert.match(til03.follows, /#173\b/, "TIL-03 follow-up must cite #173");
  assert.match(til03.follows, /#285\b/, "TIL-03 follow-up must cite #285");
  assert.match(til03.proof, /`SECURITY\.md`/, "TIL-03 proofs must cite SECURITY.md");
  assert.match(
    til03.proof,
    /`elastos\/crates\/elastos-component-worker\/src\/load\.rs`/,
    "TIL-03 proofs must cite elastos-component-worker load.rs",
  );

  const til04 = byId.get("TIL-04");
  assert.ok(til04, "TIL-04 row must exist");
  assert.equal(
    til04.status,
    "partial-v3.0-continued-v3.1",
    "TIL-04 must not be shipped-v3.0 while other native providers remain unconfined",
  );
  for (const confined of ["did", "wallet", "model", "llama-server"]) {
    assert.match(til04.shipped, new RegExp(`\\b${confined}\\b`), `TIL-04 must list confined provider ${confined}`);
  }
  assert.match(til04.follows, /#173\b/, "TIL-04 follow-up must cite #173 for remaining unconfined providers");
  assert.match(til04.proof, /`SECURITY\.md`/, "TIL-04 proofs must cite SECURITY.md");
  for (const path of [
    "elastos/crates/elastos-runtime/src/provider/os_entry.rs",
    "elastos/crates/elastos-runtime/src/provider/model_plan.rs",
    "elastos/crates/elastos-runtime/src/provider/engine_plan.rs",
    "elastos/crates/elastos-server/src/server_infra.rs",
    "elastos/crates/elastos-server/src/confine_helper_tests.rs",
  ]) {
    assert.ok(til04.proof.includes(`\`${path}\``), `TIL-04 proofs must cite ${path}`);
    assert.equal(existsSync(resolve(repoRoot, path)), true, `cited confinement path must exist: ${path}`);
  }

  const til09 = byId.get("TIL-09");
  assert.ok(til09, "TIL-09 row must exist");
  assert.equal(
    til09.status,
    "partial-v3.0-continued-v3.1",
    "TIL-09 must stay partial while protected content is --with-only",
  );
  assert.match(til09.shipped, /--with/, "TIL-09 must state protected-content and custody components stay --with-only");
  assert.match(
    til09.shipped,
    /hidden from default Home/i,
    "TIL-09 must disclose protected-content and custody are hidden from default Home",
  );
  assert.match(til09.follows, /#48\b/, "TIL-09 follow-up must cite external cryptographic review (#48)");
  assert.match(til09.proof, /`SECURITY\.md`/, "TIL-09 proofs must cite SECURITY.md");
  assert.match(til09.proof, /`ROADMAP\.md`/, "TIL-09 proofs must cite ROADMAP.md");
});

test("truth-in-labeling matrix excludes internal build-plan unit references", () => {
  assert.equal(existsSync(matrixPath), true, "docs/V3_TRUTH_IN_LABELING.md must exist");
  const source = readFileSync(matrixPath, "utf8");
  assert.doesNotMatch(
    source,
    /\bUnit\s+\d+\b/i,
    "docs/V3_TRUTH_IN_LABELING.md must not leak internal build-plan unit numbers",
  );
});
