import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const repo = fileURLToPath(new URL("../", import.meta.url));
const checker = "scripts/demo-rong-truth-check.mjs";
const matrix = "docs/V3_TRUTH_IN_LABELING.md";
const cargo = "elastos/crates/elastos-server/Cargo.toml";
// One leaf process at a time, 5 s within the 60 s test budget. Neither probe starts workers.
const options = { cwd: repo, encoding: "utf8", timeout: 5000, killSignal: "SIGKILL", maxBuffer: 65536 };

function cli(...args) {
  const result = spawnSync(process.execPath, [checker, "--json", ...args], options);
  assert.ifError(result.error);
  assert.equal(result.stderr, "");
  const report = JSON.parse(result.stdout);
  assert.equal(result.status, report.ok ? 0 : 1);
  return report;
}

test("real matrix passes and binds the exact bytes", () => {
  assert.equal(existsSync(join(repo, checker)), true, checker);
  const digest = createHash("sha256").update(readFileSync(join(repo, matrix))).digest("hex");
  assert.deepEqual(cli(), { ok: true, matrix_sha256: digest, errors: [] });
});

const shipped = "shipped-v3.0";
const partial = "partial-v3.0-continued-v3.1";
const planned = "planned-v3.1";
const header = "| ID | Area | Status | Shipped in v3.0 (proved) | Follows in v3.1 (not in v3.0) | Proof paths & commands |\n| --- | --- | --- | --- | --- | --- |\n";
function row(claim, status = shipped, proof = "`docs/check.md`", area = "Install") {
  return `${header}| TIL-01 | ${area} | ${status} | ${claim} | Agents and services by default (#178, #209, #210) | ${proof} |\n`;
}
async function fixture(t) {
  assert.equal(existsSync(join(repo, checker)), true, checker);
  const root = mkdtempSync(join(tmpdir(), "truth-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  function put(name, data) {
    mkdirSync(dirname(join(root, name)), { recursive: true });
    writeFileSync(join(root, name), data);
  }
  put(cargo, '[features]\ndefault = ["home"] # "prototype-agents"\nprototype-agents = []\n');
  put("components.json", JSON.stringify({ external: { services: {}, "custody-provider": {}, "test-tool": {} },
    capsules: { extras: {} }, profiles: { home: { components: ["wallet"] } } }));
  put("SECURITY.md", "Open issues #178, #209, #210");
  put("docs/check.md", "proof");
  const { checkTruthMatrix } = await import("./demo-rong-truth-check.mjs");
  function check(text, message) {
    put(matrix, text);
    const report = checkTruthMatrix({ root });
    assert.deepEqual(report.errors, message ? [message] : [], text.slice(-180));
    assert.equal(report.ok, !message);
  }
  return { root, put, check };
}

test("strict checks pending rows in the selected matrix", async t => {
  const { root, put } = await fixture(t);
  put("extra.md", row("Under review", "pending-v3.0-check"));
  const args = ["--root", root, "--matrix", "extra.md"];
  assert.equal(cli(...args).ok, true);
  assert.deepEqual(cli(...args, "--strict").errors, ["Line 3 needs a final status."]);
  assert.deepEqual(cli("--matrix").errors, ["Check the command options."]);
  assert.deepEqual(cli("--root", join(root, "gone")).errors, ["Check the repository root."]);
  assert.deepEqual(cli("--root", root).errors, ["Check that the matrix is readable UTF-8."]);
  symlinkSync(join(repo, checker), join(root, "alias.mjs"));
  const alias = spawnSync(process.execPath, [join(root, "alias.mjs"), ...args, "--strict"], options);
  assert.equal(alias.status, 1);
  assert.equal(alias.stderr.trim(), "Line 3 needs a final status.");
});

test("proof paths stay inside the checkout and every citation counts", async t => {
  const { check, root, put } = await fixture(t);
  put("docs/Plan A: 😀.md", "ok");
  put("scripts/run.mjs", "ok");
  symlinkSync("check.md", join(root, "docs/link.md"));
  symlinkSync(join(repo, matrix), join(root, "docs/out.md"));
  check(row("Ready", partial, "`docs/Plan A: 😀.md`; `docs/link.md`; `node scripts/run.mjs --check`"));
  check(row("Ready", shipped, "`node scripts/run.mjs --check`"));
  for (const path of ["docs/missing.md", "docs/out.md", "docs", "docs/./check.md", "docs//check.md",
    "docs/../docs/check.md", "/docs/check.md", "docs/check.md?", "docs/check.md#x", "[::1]/x",
    "node scripts/run.mjs docs/gone.md", "scripts/run.mjs --file=docs/gone.md", "scripts/gone.sh --check", "MISSING.md", ""]) {
    check(row("Ready", planned, "`docs/check.md`; `" + path + "`"), "Line 3 needs an existing file inside the repository.");
  }
  for (const status of [shipped, partial]) {
    check(row("Ready", status, "`components.json`"), "Line 3 needs a test, script or document as proof.");
  }
  check(row("Ready", planned, "Later"));
  check(row("Ready", shipped, "`docs/check.md"), "Line 3 has an incomplete proof citation.");
});

test("Cargo defaults control agent claims", async t => {
  const { check, put } = await fixture(t);
  const reason = "Line 3 claims agents that the default build omits.";
  for (const name of ["AGENTS", "Agent", "prototypeAgents", "PrOtOtYpE-AgEnTs"]) check(row(name + " on by default"), reason);
  check(row("Ready", shipped, undefined, "Agents under shared authority"), reason);
  check(row("No default-on agent product path", shipped, undefined, "Agents"), reason);
  check(row("defaultEnabledAgents", partial), reason);
  check(row("Default-enabled agents", partial), reason);
  check(row("Agents available on request", partial));
  put(cargo, "[features]\ndefault = [\n  'prototype-agents',\n]\n");
  check(row("Agents enabled by default"));
  for (const data of ["", "[features]\ndefault = [broken]", "[features]\ndefault = []\ndefault = []"]) {
    put(cargo, data);
    check(row("Ready"), "Check the Cargo feature defaults.");
  }
});

test("Home profile controls default component claims", async t => {
  const { check, put } = await fixture(t);
  const reason = "Line 3 claims a component outside the default Home profile.";
  for (const name of ["SERVICES", "custodyProvider", "CuStOdY-Provider", "test-tool", "extras"]) {
    check(row(name + " is installed by default in Home", partial), reason);
    check(row("Default Home includes " + name), reason);
  }
  check(row("Installed by default", shipped, undefined, "Services"), reason);
  check(row("Services ship with Home"), reason);
  check(row("Wallet stays optional; servicesInstalledByDefault", partial), reason);
  check(row("Services are optional but custody-providers ship by default", partial), reason);
  check(row("Services installed by default and custody stays optional", partial), reason);
  check(row("Services installed by default, not in v3.1"), reason);
  check(row("Wallet installed by default; services stay optional"));
  check(row("Services are not installed by default", partial));
  put("components.json", '{"profiles":{"home":{"components":["services"]}},"extra":{"title":"A: 😀"}}');
  check(row("Home installs services by default"));
  put("components.json", '{"external":{"custody":{}},"profiles":{"home":{"components":["custody-provider"]}}}');
  check(row("Home installs custody-provider by default"));
  check(row("Home installs custody by default"), reason);
  for (const bad of ["{", "{}", '{"profiles":{"home":{"components":[1]}}}']) {
    put("components.json", bad);
    check(row("Ready"), "Check the Home component list.");
  }
});

test("open findings apply to shipped claims and clear with the source", async t => {
  const { check, put } = await fixture(t);
  for (const [id, name] of [[178, "Trusted-display approval"], [209, "hostedOperatorProtection"],
    [210, "Locked-Home OS-user protection"]]) {
    const reason = `Line 3 claims protection still open under #${id}.`;
    check(row(name), reason);
    check(row("Ready (#" + id + ")"), reason);
    check(row(name, partial), reason);
    check(row(name, planned));
  }
  put("SECURITY.md", "Other findings #1780 and #2090");
  check(row("Trusted display approval, hosted operator protection and locked Home OS user protection"));
});

test("malformed or oversized inputs refuse without printing their contents", async t => {
  const { check, put } = await fixture(t);
  for (const bad of ["", header, row("Ready", "typo"), row("a|b")]) check(bad, "Check the matrix table and status values.");
  const valid = row("Ready");
  const limit = 256 * 1024;
  check(valid.padEnd(limit));
  check(valid.padEnd(limit + 1), "Each input file must fit in 256 KiB.");
  put("SECURITY.md", "");
  check(valid, "SECURITY.md needs a statement of current limits.");
  put("SECURITY.md", Buffer.from([255]));
  check(valid, "Check that SECURITY.md is readable UTF-8.");
});

test("qualifiers cannot hide a default claim", async t => {
  const { check } = await fixture(t);
  for (const status of [partial, shipped]) {
    for (const claim of ["Default Home includes services, not in v3.1", "Optional services ship by default",
      "Services installed by default (not in v3.1)", "Services ship by default not in the experimental profile",
      "Default Home includes services (not installed in v3.1)", "Default Home includes services, hidden from guests",
      "Services (hidden from guests) ship by default", "Services not installed in v3.1 ship by default in v3.0",
      "No extra setup and services installed by default", "Default Home includes wallet, services",
      "Wallet is hidden from default Home but services ship by default"]) {
      check(row(claim, status), "Line 3 claims a component outside the default Home profile.");
    }
    check(row("Default-enabled agents (not in v3.1)", status), "Line 3 claims agents that the default build omits.");
    check(row("Default-enabled agents (not enabled in v3.1)", status), "Line 3 claims agents that the default build omits.");
  }
  for (const claim of ["Default Home excludes services", "Home omits services by default", "Agents are off by default",
    "Services are hidden from default Home", "Services are not installed by default", "Agents are not enabled by default"]) check(row(claim));
  check(row("Services stay optional; wallet ships by default", partial, undefined, "Services and Wallet"));
  check(row("Installed by default", partial, undefined, "Services"), "Line 3 claims a component outside the default Home profile.");
  check(row("Enabled by default (not in v3.1)", partial, undefined, "Agents"), "Line 3 claims agents that the default build omits.");
  check(row("Wallet is enabled by default", partial, undefined, "Agents and Wallet"));
  check(row("Default-enabled Wallet", partial, undefined, "Agents and Wallet"));
});

test("shipped areas and optional protections still count", async t => {
  const { check } = await fixture(t);
  check(row("No extra setup needed", shipped, undefined, "Services"), "Line 3 claims a component outside the default Home profile.");
  for (const [id, name] of [[178, "Trusted-display approval"], [209, "Hosted operator protection"], [210, "Locked Home OS user protection"]]) {
    const reason = `Line 3 claims protection still open under #${id}.`;
    check(row("No extra setup needed", shipped, undefined, name), reason);
    for (const suffix of [" (optional)", ", not in v3.1", " not on older devices"]) check(row(name + suffix, partial), reason);
    check(row("Optional protection (#" + id + ")"), reason);
  }
});

test("component names distinguish Home installs from ordinary custody and node usage", async t => {
  const { check, put } = await fixture(t);
  put("components.json", JSON.stringify({ external: { custody: {}, node: {}, creator: {} },
    profiles: { home: { components: ["Wallet"] } } }));
  for (const status of [partial, shipped]) {
    check(row("Default key custody on a local node", status, undefined, "Passkey sign-in, locked-Home custody and Recovery Kit"));
    check(row("Default creator name and local node", status));
    check(row("Home uses a local node by default; key custody by default", status));
  }
  for (const name of ["custody", "node", "creator"]) {
    check(row("Home installs " + name + " by default", partial), "Line 3 claims a component outside the default Home profile.");
  }
  check(row("Ready", shipped, undefined, "Custody capsule"), "Line 3 claims a component outside the default Home profile.");
  check(row("Default Home includes Wallet and custody", partial), "Line 3 claims a component outside the default Home profile.");
});

test("catalog keys and Home values match across case and word breaks", async t => {
  const { check, put } = await fixture(t);
  put("components.json", JSON.stringify({ external: { "Mixed-Tool": {} }, capsules: { "Extra-App": {}, "LOCAL-App": {} },
    profiles: { home: { components: ["Wallet", "Local-App"] } } }));
  for (const name of ["MIXED-TOOLS", "mixedTool", "extraApp"]) {
    check(row("Default Home includes " + name, partial), "Line 3 claims a component outside the default Home profile.");
  }
  check(row("Default Home includes localApp and WALLET"));
});

test("Cargo follows local feature edges once, including cycles", async t => {
  const { put, check } = await fixture(t);
  const features = '[features]\ndefault = ["bundle"]\nbundle = ["extras", "dep:prototype-agents", "other/prototype-agents"]\n';
  put(cargo, features + 'extras = ["bundle", "prototype-agents"]\n');
  check(row("Agents enabled by default"));
  put(cargo, features + 'extras = ["bundle"]\n');
  check(row("Agents enabled by default"), "Line 3 claims agents that the default build omits.");
  put(cargo, (features + "extras = []").padEnd(256 * 1024));
  check(row("Ready"));
  for (const bad of ['extras = [broken]', 'extras = []\nextras = []', 'extras = ["broken"']) {
    put(cargo, features + bad);
    check(row("Ready"), "Check the Cargo feature defaults.");
  }
  put(cargo, (features + "extras = []").padEnd(256 * 1024 + 1));
  check(row("Ready"), "Each input file must fit in 256 KiB.");
});

test("proof commands verify root files after flags", async t => {
  const { check, put } = await fixture(t);
  put("scripts/run.mjs", "ok");
  put("INPUT.md", "ok");
  put("docs/Plan A: 😀.md", "ok");
  const proof = args => row("Ready", shipped, "`node scripts/run.mjs " + args + "`");
  for (const args of ["--matrix MISSING.md", "--check MISSING.md", "--matrix=missing.JSON", "--mode fast missing.md",
    "--check INPUT.md missing.md", "--matrix INPUT.md?", "--file=INPUT.md#x", "--file=[::1]/x", "--file=/INPUT.md",
    "--matrix", "--file=", "--file=docs/./check.md", "--file=docs/../docs/check.md", "--file=docs//check.md"]) {
    check(proof(args), "Line 3 needs an existing file inside the repository.");
  }
  check(proof("--matrix INPUT.md --file=components.json --mode fast"));
  check(proof('--matrix "docs/Plan A: 😀.md" --commit abcdef0 --digest ' + "a".repeat(64)));
});

test("matrix selection stays in the checkout and planned rows need proof text", async t => {
  const { root, check } = await fixture(t);
  symlinkSync(join(repo, matrix), join(root, "outside.md"));
  for (const path of ["outside.md", join(repo, matrix)]) {
    assert.deepEqual(cli("--root", root, "--matrix", path), { ok: false, matrix_sha256: null, errors: ["Select a matrix inside the repository."] });
  }
  check(row("Later", planned, ""), "Check the matrix table and status values.");
  check(row("Later", planned, "Pending review"));
  symlinkSync(matrix, join(root, "inside.md"));
  assert.equal(cli("--root", root, "--matrix", "inside.md").ok, true);
});

test("product-data runs the checker and propagates a refusal", () => {
  const gate = "scripts/test-source-gate.sh";
  const result = spawnSync("bash", ["-c", `
    python3() { :; }
    bash() { :; }
    node() { if [[ "$*" == scripts/demo-rong-truth-check.mjs ]]; then return 23; fi; }
    source "$0" product-data
  `, gate], options);
  assert.ifError(result.error);
  assert.equal(result.status, 23, result.stderr);
});
