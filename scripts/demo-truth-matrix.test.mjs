import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, symlinkSync } from "node:fs";
import { tmpdir } from "node:os";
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
  "Missing in v3.0",
  "Proof paths & commands",
]);

const ALLOWED_STATUSES = Object.freeze([
  "shipped-v3.0",
  "partial-v3.0",
  "missing-v3.0",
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
    assert.ok(row.follows.length > 0, `${row.id}: Missing in v3.0 column must be non-empty`);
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
    "partial-v3.0",
    "TIL-03 stays partial while Home can obtain the capability of each app",
  );
  assert.match(til03.shipped, /separate worker runs Bus v1 and v2 guests/i);
  assert.match(til03.shipped, /Home runs each Component in a closed worker process of its own/i);
  assert.doesNotMatch(til03.shipped, /admitted bytes only|no guest start yet/i);
  assert.doesNotMatch(til03.shipped, /in-process|does not launch that worker/i);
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
    "partial-v3.0",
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
    "partial-v3.0",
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

// Nothing keeps a line number right in this table, so it names functions.
test("each function that the truth table names is in the file beside it", () => {
  const source = readFileSync(matrixPath, "utf8");
  assert.doesNotMatch(source, /\.rs`?:\d/);
  const cited = [...source.matchAll(/`([^`]+\.rs)` \(([^)]+)\)/g)];
  assert.deepEqual([...new Set(cited.map(([, file]) => file.split("/").at(-1)))].sort(),
    ["home_key_custody.rs", "home_lock_gateway.rs", "server_infra.rs", "update.rs", "update_controller.rs"]);
  for (const [, file, names] of cited) {
    const code = readFileSync(resolve(repoRoot, file), "utf8").replace(/\/\/.*/g, "");
    for (const name of names.split(", ")) assert.match(code, new RegExp(`\\b${name}\\(`), `${file}: ${name}`);
  }
});

test("the capsule model distinguishes confined and ordinary provider starts", () => {
  const model = readFileSync(resolve(repoRoot, "docs/CAPSULE_MODEL.md"), "utf8");
  assert.match(model, /Wallet and DID use confined starts/);
  assert.match(model, /localhost, object and chain providers use path allow-lists/);
  assert.match(model, /still use ordinary host processes/);
  assert.doesNotMatch(model, /only the model provider is partly confined/i);
});

const wiringPath = resolve(repoRoot, "docs/V3_WIRING_STATUS.md");

/** Whether this line lies in a test module of the file, as rustfmt writes one: closed by a brace at the margin. */
function inTests(lines, number) {
  for (let at = number - 2; at >= 0 && lines[at] !== "}"; at -= 1) {
    if (/^mod \w+ \{$/.test(lines[at])) return /^#\[cfg\((?:test|all\(.*\btest\b.*\))\)\]$/.test(lines[at - 1] ?? "");
  }
  return false;
}

function checkCaller(cell, sources, root = repoRoot) {
  const ref = /^wired `([A-Za-z_]\w*)` at `(elastos\/crates\/elastos-[a-z-]+\/src\/(?:[a-z_]+\/)*[a-z0-9_]+\.rs):([1-9]\d*)`$/.exec(cell);
  assert.ok(ref, `Expected a call and its source line in ${cell}`);
  const [, name, file, number] = ref;
  const path = resolve(root, file);
  assert.ok(existsSync(path) && realpathSync.native(path) === path, `Missing source for ${cell}`);
  if (!sources.has(file)) sources.set(file, readFileSync(path, "utf8").split(/\r?\n/));
  const line = sources.get(file)[number - 1] ?? "";
  const code = line.split(/\/\/|\/\*|"/, 1)[0];
  assert.ok(!/\bfn\s/.test(code) && new RegExp(`\\b${name}(?:::<[\\w, ]+>)?\\s*\\(`).test(code),
    `Missing call for ${cell}`);
  assert.ok(!inTests(sources.get(file), Number(number)), `Only a test calls it at ${cell}`);
}

test("each wired v3 row names a call on the cited source line", () => {
  assert.ok(existsSync(wiringPath), "Missing docs/V3_WIRING_STATUS.md");
  const source = readFileSync(wiringPath, "utf8");
  const rows = source.split(/\r?\n/).filter(line => line.includes("|"));
  assert.equal(rows[0], "| What it does | Production caller | In `elastos` |");
  assert.match(rows[1], /^\| --- \| --- \| --- \|$/);
  const sources = new Map();
  for (const row of rows.slice(2)) {
    const cells = row.split("|").map(cell => cell.trim());
    assert.equal(cells.length, 5, row);
    const [left, purpose, caller, build, right] = cells;
    assert.ok(!left && purpose && build && !right, row);
    // Nothing keeps a line number right in this column, so it names files only.
    assert.doesNotMatch(build, /\.rs:\d/, row);
    if (caller.startsWith("not yet wired — ")) {
      assert.match(caller, /^not yet wired — .+ \(U\d\d\)$/, row);
    } else {
      checkCaller(caller, sources);
      // Falsify every symbol, including repeated calls in the same file.
      const missing = caller.replace("wired `", "wired `missing_");
      assert.throws(() => checkCaller(missing, sources), { message: `Missing call for ${missing}` });
    }
    // The checks of a build name their call too, so a moved line is noticed.
    for (const [, name = "", line] of build.matchAll(/(?:`(\w+)` at )?`build_cmd\.rs:([^`]*)`/g)) {
      checkCaller(`wired \`${name}\` at \`elastos/crates/elastos-server/src/build_cmd.rs:${line}\``, sources);
    }
  }
  assert.ok(sources.size, "Expected at least one production caller");
});

test("a declaration, comment or unrelated line cannot stand in for a call", () => {
  const file = "elastos/crates/elastos-server/src/main.rs";
  const lines = ["fn start() {", "// start()", "restart()", 'log("start()")', "start::<A, B>(arg)"];
  const sources = new Map([[file, lines]]);
  const reference = (name, n) => `wired \`${name}\` at \`${file}:${n}\``;
  checkCaller(reference("start", 5), sources);
  for (const [name, n] of [
    ["start", 1], ["start", 2], ["start", 3], ["start", 4], ["start", 6],
    ["START", 5], ["Start", 5], ["starts", 5], ["startGuest", 5],
  ]) {
    const cell = reference(name, n);
    assert.throws(() => checkCaller(cell, sources), { message: `Missing call for ${cell}` });
  }
});

test("a call in a test module is no production caller", () => {
  const file = "elastos/crates/elastos-server/src/main.rs";
  for (const guard of ["#[cfg(test)]", "#[cfg(all(test, unix))]"]) {
    const sources = new Map([[file, ["fn run() {", "    start();", "}", guard, "mod tests {", "    fn one() {", "        start();", "    }", "}",
      "fn again() {", "    start();", "}"]]]);
    const reference = (number) => `wired \`start\` at \`${file}:${number}\``;
    checkCaller(reference(2), sources);
    checkCaller(reference(11), sources);
    assert.throws(() => checkCaller(reference(7), sources), { message: `Only a test calls it at ${reference(7)}` });
  }
});

test("a wired citation requires an existing Rust file and a positive line number", () => {
  const cite = path => `wired \`start\` at \`elastos/crates/elastos-server/src/${path}\``;
  const missing = cite("missing_caller.rs:1");
  assert.throws(() => checkCaller(missing, new Map()), { message: `Missing source for ${missing}` });
  for (const path of [
    "", "main.rs:0", "main.rs", "main.rs:1?", "main.rs#1", "/main.rs:1",
    "./main.rs:1", "../main.rs:1", "api//main.rs:1", "[::1]/main.rs:1", "MAIN.rs:1",
  ]) {
    const cell = cite(path);
    assert.throws(() => checkCaller(cell, new Map()), { message: `Expected a call and its source line in ${cell}` });
  }
});

test("a source alias cannot replace the cited Rust file", t => {
  const root = mkdtempSync(resolve(tmpdir(), "wiring-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const file = "elastos/crates/elastos-server/src/agent_admission.rs";
  const alias = resolve(root, file);
  mkdirSync(dirname(alias), { recursive: true });
  symlinkSync(resolve(repoRoot, file), alias);
  const cell = `wired \`require_build\` at \`${file}:265\``;
  assert.throws(() => checkCaller(cell, new Map(), root), { message: `Missing source for ${cell}` });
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

test("the matrix distinguishes journeys from checks and names the limits of the rehearsal", () => {
  const matrix = readFileSync(matrixPath, "utf8");
  const wiring = readFileSync(wiringPath, "utf8");
  assert.match(matrix, /(?:path|journey) 34/i);
  assert.match(matrix.split("\n").find(line => line.startsWith("| TIL-09 ")), /Marketplace.*sale.*test chain/);
  assert.match(wiring, /question[^\n.]*open/);
  const anchor = wiring.match(/V3_TRUTH_IN_LABELING\.md#([\w-]+)/)[1];
  const headings = [...matrix.matchAll(/^## (.+)$/gm)].map(([, title]) =>
    title.toLowerCase().replace(/[^\w -]/g, "").replaceAll(" ", "-"));
  assert.ok(headings.includes(anchor), anchor);
});
