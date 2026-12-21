import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs, { existsSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import test from "node:test";
const repo = dirname(import.meta.dirname), checker = "scripts/demo-rong-truth-check.mjs", digest = data => createHash("sha256").update(data).digest("hex");
const matrix = "docs/V3_TRUTH_IN_LABELING.md", cargo = "elastos/crates/elastos-server/Cargo.toml", manifest = "components.json";
const shipped = "shipped-v3.0", partial = "partial-v3.0-continued-v3.1", planned = "planned-v3.1", follows = "Agents and services by default (#178, #209, #210)";
const agents = "Line 3 claims agents that the default build omits.", hidden = "Line 3 claims a component outside the default Home profile.";
const missing = "Line 3 needs an existing file inside the repository.", invalid = "Check the matrix table and status values.";
const oversized = "Each input file must fit in 256 KiB.", limit = 256 * 1024, open = id => `Line 3 claims protection still open under #${id}.`;
const gaps = [[178, "Trusted-display approval"], [209, "Hosted operator protection", "hostedOperatorProtection"], [210, "Locked Home OS user protection", "Locked-Home OS-user protection"]];
const header = "| ID | Area | Status | Shipped in v3.0 (proved) | Follows in v3.1 (not in v3.0) | Proof paths & commands |\n| --- | --- | --- | --- | --- | --- |\n";
const row = (claim, status = shipped, area = "Install", proof = "`docs/check.md`") => `${header}| TIL-01 | ${area} | ${status} | ${claim} | ${follows} | ${proof} |\n`;
const options = { cwd: repo, encoding: "utf8", timeout: 5000, killSignal: "SIGKILL", maxBuffer: 65536 }; // One leaf for 5 s within 60 s.
function cli(status, ...args) {
  const result = spawnSync(process.execPath, [checker, "--json", ...args], options), report = JSON.parse(result.stdout);
  assert.deepEqual([result.error, result.stderr, result.status, report.ok], [undefined, "", status, status === 0]);
  return report;
}
test("real matrix passes and binds the exact bytes", () => {
  assert.equal(existsSync(join(repo, checker)), true, checker);
  assert.deepEqual(cli(0), { ok: true, matrix_sha256: digest(readFileSync(join(repo, matrix))), errors: [] });
});
const fixture = (name, run) => test(name, async t => {
  assert.equal(existsSync(join(repo, checker)), true, checker);
  const { checkTruthMatrix } = await import("./demo-rong-truth-check.mjs"), root = mkdtempSync(join(tmpdir(), "truth-")), path = file => join(root, file);
  t.after(() => rmSync(root, { recursive: true, force: true }));
  function put(file, data) { mkdirSync(dirname(path(file)), { recursive: true }); writeFileSync(path(file), data); return data; }
  put(cargo, '[features]\ndefault = ["home"] # "prototype-agents"\nprototype-agents = []\n');
  put(manifest, JSON.stringify({ external: { services: {}, "custody-provider": {}, "test-tool": {}, custody: {}, creator: {}, node: {} },
    capsules: { extras: {} }, profiles: { home: { components: ["wallet"] } } }));
  put("SECURITY.md", "Open issues #178, #209, #210");
  for (const file of ["docs/check.md", "docs/Plan A: 😀.md", "scripts/run.mjs", "INPUT.md"]) put(file, "ok");
  function verify(text, error, beforeRead) {
    put(matrix, text); beforeRead?.();
    const { ok, errors } = checkTruthMatrix({ root }); assert.deepEqual([ok, errors], [!error, error ? [error] : []], text.slice(-180));
  }
  const check = (claims, error, status, area) => [claims].flat().forEach(c => verify(row(c, status, area), error));
  const both = (claims, error, area) => { for (const status of [partial, shipped]) check(claims, error, status, area); };
  const source = (file, data, error, claim = "Ready") => { put(file, data); check(claim, error); };
  const proof = (text, error, status) => verify(row("Ready", status, undefined, text), error);
  symlinkSync(join(repo, checker), path("alias.mjs")); run({ t, root, path, put, source, check, both, verify, proof });
});
fixture("strict checks pending rows in the selected matrix", ({ root, path, put }) => {
  const pending = put("extra.md", row("Under review", "pending-v3.0-check")), args = ["--root", root, "--matrix", "extra.md"];
  assert.deepEqual(cli(0, ...args), { ok: true, matrix_sha256: digest(pending), errors: [] });
  assert.deepEqual(cli(1, ...args, "--strict"), { ok: false, matrix_sha256: digest(pending), errors: ["Line 3 needs a final status."] });
  for (const [error, ...argv] of [["Check the command options.", "--matrix"], ["Check the repository root.", "--root", path("gone")],
    ["Check that the matrix is readable UTF-8.", "--root", root]]) assert.deepEqual(cli(1, ...argv), { ok: false, matrix_sha256: null, errors: [error] });
  const alias = spawnSync(process.execPath, [path("alias.mjs"), ...args, "--strict"], options);
  assert.deepEqual([alias.status, alias.stderr.trim(), alias.stdout], [1, "Line 3 needs a final status.", ""]);
});
fixture("preserved CLI symlink uses the real checkout", ({ path }) => {
  const result = spawnSync(process.execPath, ["--preserve-symlinks-main", path("alias.mjs")], options);
  assert.deepEqual([result.status, result.stdout.trim(), result.stderr], [0, "Truth matrix passed.", ""]);
});
for (const file of [cargo, manifest, "SECURITY.md"]) fixture(file + " stays in the checkout", ({ path, check }) => {
  renameSync(path(file), path("inside")); symlinkSync(path("inside"), path(file)); check("Ready");
  renameSync(path(file), path("link")); symlinkSync(join(repo, file), path(file)); check("Ready", `Keep ${basename(file)} inside the repository.`);
});
fixture("matrix selection stays in the checkout and planned rows need proof text", ({ root, path, proof }) => {
  symlinkSync(join(repo, matrix), path("outside.md"));
  for (const file of ["outside.md", join(repo, matrix)]) assert.deepEqual(cli(1, "--root", root, "--matrix", file),
    { ok: false, matrix_sha256: null, errors: ["Select a matrix inside the repository."] });
  proof("", invalid, planned); proof("Pending review", null, planned);
  symlinkSync(matrix, path("inside.md")); assert.equal(cli(0, "--root", root, "--matrix", "inside.md").ok, true);
});
fixture("proof paths stay inside the checkout and every citation counts", ({ path, proof }) => {
  symlinkSync("check.md", path("docs/link.md")); symlinkSync(join(repo, matrix), path("docs/out.md"));
  proof("`docs/Plan A: 😀.md`; `docs/link.md`; `node scripts/run.mjs --check`", null, partial); proof("`node scripts/run.mjs --check`");
  for (const file of ["docs/missing.md", "docs/out.md", "docs", "docs/./check.md", "docs//check.md", "docs/../docs/check.md", "/docs/check.md",
    "docs/check.md?", "docs/check.md#x", "[::1]/x", "node scripts/run.mjs docs/gone.md", "scripts/run.mjs --file=docs/gone.md",
    "scripts/gone.sh --check", "MISSING.md", ""]) proof("`docs/check.md`; `" + file + "`", missing, planned);
  for (const status of [shipped, partial]) proof("`components.json`", "Line 3 needs a test, script or document as proof.", status);
  proof("Later", null, planned); proof("`docs/check.md", "Line 3 has an incomplete proof citation.");
});
fixture("proof commands verify root files after flags", ({ proof }) => {
  for (const arg of ["--commit missing.md", "--matrix MISSING.md", "--check MISSING.md", "--matrix=missing.JSON", "--mode fast missing.md", "--check INPUT.md missing.md",
    "--matrix INPUT.md?", "--file=INPUT.md#x", "--file=[::1]/x", "--file=/INPUT.md", "--matrix", "--file=", "--file=docs/./check.md",
    "--file=docs/../docs/check.md", "--file=docs//check.md"]) proof("`node scripts/run.mjs " + arg + "`", missing);
  proof("`node scripts/run.mjs --matrix INPUT.md --file=components.json --mode fast`");
  proof('`node scripts/run.mjs --matrix "docs/Plan A: 😀.md" --commit abcdef0 --digest ' + "a".repeat(64) + "`");
  for (const flag of ["--mode", "--commit", "--digest", "--file", "--matrix"])
    for (const tail of ["--file", "--matrix"].includes(flag) ? ["= INPUT.md", "=\tINPUT.md"] : ["", "=", "= INPUT.md", " --check", ' ""', "=''", ' " "'])
      proof("`node scripts/run.mjs " + flag + tail + "`", "Line 3 needs a value for " + flag + ".");
  proof("`node scripts/run.mjs --mode=fast --commit=abcdef0 --digest=sha256:" + "a".repeat(64) + "`");
});
fixture("proof flags check extensionless names", ({ proof, put }) => {
  for (const flag of ["--check", "--mode fast"]) proof("`docs/check.md " + flag + " LICENSE`", missing);
  put("LICENSE", "ok"); proof("`docs/check.md --check LICENSE`");
});
fixture("malformed or oversized inputs refuse without printing their contents", ({ verify, source, t }) => {
  for (const bad of ["", header, row("Ready", "typo"), row("a|b")]) verify(bad, invalid);
  verify(row("Ready").padEnd(limit)); verify(row("Ready").padEnd(limit + 1), oversized, () => t.mock.method(fs, "openSync"));
  assert.equal(fs.openSync.mock.callCount(), 0);
  source("SECURITY.md", "", "SECURITY.md needs a statement of current limits."); source("SECURITY.md", Buffer.from([255]), "Check that SECURITY.md is readable UTF-8.");
});
for (const change of ["replacement", "redirection", "growth", "truncation"]) fixture("matrix read detects " + change, ({ t, path, verify }) => {
  const { openSync } = fs, reads = t.mock.method(fs, "readSync"), changed = "Check the matrix again. The file changed during the check."; let fd;
  verify(row("Ready"), change === "growth" ? oversized : changed, () => t.mock.method(fs, "openSync", (file, ...args) => {
    if (change === "replacement") { renameSync(file, path("old")); writeFileSync(file, row("Ready")); }
    else if (change === "redirection") { renameSync(path("docs"), path("other")); symlinkSync("other", path("docs")); }
    else fs.truncateSync(file, change === "growth" ? limit + 2 : 0);
    fd = openSync(file, ...args); return fd;
  }, { times: 1 }));
  assert.deepEqual(reads.mock.calls.map(c => c.result), change === "growth" ? [limit + 1] : change === "truncation" ? [0] : []);
  assert.throws(() => fs.fstatSync(fd), { code: "EBADF" });
});
fixture("Cargo defaults control agent claims", ({ check, source }) => {
  for (const name of ["AGENTS", "Agent", "prototypeAgents", "PrOtOtYpE-AgEnTs"]) check(name + " on by default", agents);
  check("Ready", agents, shipped, "Agents under shared authority"); check("No default-on agent product path", agents, shipped, "Agents");
  check(["defaultEnabledAgents", "Default-enabled agents"], agents, partial); check("Agents available on request", null, partial);
  for (const eol of ["\n", "\r\n"]) source(cargo, ["[features]", "default = [", "  'prototype-agents',", "]", ""].join(eol), null, "Agents enabled by default");
  for (const bad of ["", "[features]\ndefault = [broken]", "[features]\ndefault = []\ndefault = []"]) source(cargo, bad, "Check the Cargo feature defaults.");
});
fixture("Cargo follows local feature edges once, including cycles", ({ source }) => {
  const features = '[features]\ndefault = ["bundle"]\nbundle = ["extras", "dep:prototype-agents", "other/prototype-agents"]\n';
  source(cargo, features + 'extras = ["bundle", "prototype-agents"]\n', null, "Agents enabled by default");
  source(cargo, features + 'extras = ["bundle"]\n', agents, "Agents enabled by default");
  for (const bad of ['extras = [broken]', 'extras = []\nextras = []', 'extras = ["broken"']) source(cargo, features + bad, "Check the Cargo feature defaults.");
  for (const [size, error] of [[limit], [limit + 1, oversized]]) source(cargo, (features + "extras = []").padEnd(size), error);
});
fixture("Home profile controls default component claims", ({ check, source }) => {
  const names = ["SERVICES", "custodyProvider", "CuStOdY-Provider", "test-tool", "extras"];
  check(names.map(n => n + " is installed by default in Home"), hidden, partial); check(names.map(n => "Default Home includes " + n), hidden);
  check("Installed by default", hidden, shipped, "Services"); check(["Services ship with Home", "Services installed by default, not in v3.1"], hidden);
  check(["Wallet stays optional; servicesInstalledByDefault", "Services are optional but custody-providers ship by default",
    "Services installed by default and custody stays optional"], hidden, partial);
  check("Wallet installed by default; services stay optional"); check("Services are not installed by default", null, partial);
  source(manifest, '{"profiles":{"home":{"components":["services"]}},"extra":{"title":"A: 😀"}}', null, "Home installs services by default");
  source(manifest, '{"external":{"custody":{}},"profiles":{"home":{"components":["custody-provider"]}}}', null, "Home installs custody-provider by default");
  check("Home installs custody by default", hidden);
  for (const field of ["external", "capsules"]) for (const value of ["services", ["extras"], null, 1, false])
    source(manifest, JSON.stringify({ [field]: value, profiles: { home: { components: ["wallet"] } } }), "Check the Home component list.");
  for (const bad of ["{", "{}", '{"profiles":{"home":{"components":[1]}}}']) source(manifest, bad, "Check the Home component list.");
});
fixture("open findings apply to shipped claims and clear with the source", ({ check, source }) => {
  for (const [id, title, name = title] of gaps) for (const status of [shipped, partial, planned])
    check(status === shipped ? [name, "Ready (#" + id + ")"] : name, status === planned ? null : open(id), status);
  source("SECURITY.md", "Other findings #1780 and #2090", null, "Trusted display approval, hosted operator protection and locked Home OS user protection");
});
fixture("shipped areas and optional protections still count", ({ check }) => {
  check("No extra setup needed", hidden, shipped, "Services");
  for (const [id, name] of gaps) {
    check("No extra setup needed", open(id), shipped, name); check("Optional protection (#" + id + ")", open(id));
    for (const suffix of [" (optional)", ", not in v3.1", " not on older devices"]) check(name + suffix, open(id), partial);
  }
});
fixture("partial predicates with modifiers inherit the area", ({ check }) => {
  const claims = ["Default-shipped in v3.0", "Shipped by default", "Included in Home", "defaultIncluded", "SHIPPED", "sHiPpEd with Home", "Default-shipped (optional)"];
  check([...claims, "Installed by default in Home"], hidden, partial, "Services");
  for (const area of ["Agents", "Agents under shared authority"]) check([...claims, "Enabled by default in v3.0"], agents, partial, area);
  for (const [id, name] of gaps) check([...claims, "Default-enabled for Home", "Enabled by default in Home"], open(id), partial, name);
});
fixture("partial shipped claims count without default", ({ check }) => {
  check(["Services ship with Home", "Custody is installed", "Home includes Creator"], hidden, partial);
  check(["Agents ship with Home", "Home enables agents", "Namespace for agents ships with Home", "Namespace for agents by default"], agents, partial);
  check(["Ships with Home", "Installed in Home", "Enabled by default with Home", "installedByDefaultInHome"], hidden, partial, "Services");
});
fixture("negative predicates accept release qualifiers", ({ check }) => check("Services are not installed by default in v3.0", null, partial));
fixture("qualifiers cannot hide a default claim", ({ check, both }) => {
  both(["Included in default Home: Wallet, services", "Installed by default: services", "Shipped in Home: services", "installedByDefault: NODES",
    "Default Home ships with services", "Default Home includes wallet, services", "Home installs Wallet and NODES", "Default-shipped services",
    "defaultInstalledServices?", "DEFAULT-INCLUDED NODES", "Default-shipped #services"].map(c => c + " (optional)"), hidden);
  both(["Home includes services (is optional)", "Default Home enables #custodyProviders (available on request)", "iNcLuDeD in Home: #custodyProviders? (optional)"], hidden);
  both(["Enabled by default: agents (available on request)", "Default Home ships with agents (available on request)", "Home includes Wallet, PrOtOtYpE-AgEnTs? (optional)",
    "Default-installed agents (optional)", "Default-enabled agents (not in v3.1)", "Default-enabled agents (not enabled in v3.1)"], agents);
  both(["Not installed by default: services (optional)", "Wallet is included in Home, services stay optional", "Enabled by default: Wallet (optional)",
    "Default Home includes Wallet, services stay optional", "Home ships with Wallet and agents are available on request"]);
  both(["Default Home includes services, not in v3.1", "Optional services ship by default", "Services installed by default (not in v3.1)",
    "Services ship by default not in the experimental profile", "Default Home includes services (not installed in v3.1)", "Default Home includes services, hidden from guests",
    "Services (hidden from guests) ship by default", "Services not installed in v3.1 ship by default in v3.0", "No extra setup and services installed by default",
    "Default Home includes wallet, services", "Wallet is hidden from default Home but services ship by default"], hidden);
  check(["Default Home excludes services", "Home omits services by default", "Agents are off by default", "Services are hidden from default Home",
    "Services are not installed by default", "Agents are not enabled by default"]);
  check("Services stay optional; wallet ships by default", null, partial, "Services and Wallet");
  check("Installed by default", hidden, partial, "Services"); check("Enabled by default (not in v3.1)", agents, partial, "Agents");
  check(["Wallet is enabled by default", "Default-enabled Wallet", "Default-shipped Wallet", "Included Wallet", "Wallet shipped by default"], null, partial, "Agents and Wallet");
});
fixture("component names distinguish Home installs from ordinary custody and node usage", ({ check, both }) => {
  both("Default key custody on a local node", null, "Passkey sign-in, locked-Home custody and Recovery Kit");
  both(["Default creator name and local node", "Home uses a local node by default; key custody by default"]);
  for (const name of ["custody", "node", "creator"]) check("Home installs " + name + " by default", hidden, partial);
  check("Ready", hidden, shipped, "Custody capsule"); check("Default Home includes Wallet and custody", hidden, partial);
});
fixture("hidden components include enablement claims", ({ check }) => {
  for (const n of ["custody", "creator", "node", "CrEaToRs", "NODES"]) check(["Default-enabled " + n, n + " enabled by default", "Default Home enables " + n], hidden, partial);
  check(["defaultEnabledCustody", "Default Home enables custody?", "Default Home enables #creator", "Default Home enables custody (optional)"], hidden, partial);
});
fixture("catalog keys and Home values match across case and word breaks", ({ check, put }) => {
  put(manifest, '{"external":{"Mixed-Tool":{}},"capsules":{"Extra-App":{},"LOCAL-App":{}},"profiles":{"home":{"components":["Wallet","Local-App"]}}}');
  for (const name of ["MIXED-TOOLS", "mixedTool", "extraApp"]) check("Default Home includes " + name, hidden, partial);
  check(["Default Home includes localApp and WALLET", "LocalApp enabled by default"]);
});
test("product-data runs the checker and propagates a refusal", () => {
  const stubs = 'python3() { :; }; bash() { :; }; node() { if [[ "$*" == scripts/demo-rong-truth-check.mjs ]]; then return 23; fi; }';
  const result = spawnSync("bash", ["-c", stubs + '; source "$0" product-data', "scripts/test-source-gate.sh"], options);
  assert.deepEqual([result.error, result.status], [undefined, 23], result.stderr);
});
