#!/usr/bin/env node
import { execFileSync } from "node:child_process";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { lstatSync, readdirSync, readFileSync } from "node:fs";
import { dirname, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "..");

// Extracts the body of `kind name { ... }` from the given WIT text. Walks
// brace depth so nested records inside an interface or a one-line interface
// body both work.
const section = (text, kind, name) => {
  const open = new RegExp(`(?:^|\\n)\\s*${kind}\\s+${name}\\s*\\{`).exec(text);
  assert.ok(open, `${kind} ${name} must exist`);
  let depth = 1;
  let cursor = open.index + open[0].length;
  const bodyStart = cursor;
  while (depth > 0 && cursor < text.length) {
    const character = text[cursor];
    if (character === "{") depth += 1;
    else if (character === "}") depth -= 1;
    cursor += 1;
  }
  assert.equal(depth, 0, `${kind} ${name} braces must balance`);
  return text.slice(bodyStart, cursor - 1);
};

const includes = (text, value, message = `${value} missing`) => {
  assert.ok(text.includes(value), message);
};

// Parse the complete named Rust slice. Each entry owns one non-empty string
// literal; identifiers, expressions and unparsed syntax fail with the table name.
export const extractTable = (source, tableName) => {
  assert.match(tableName, /^[A-Za-z_]\w*$/, "table name must be a Rust identifier");
  const declarations = [...source.matchAll(new RegExp(`\\bconst\\s+${tableName}\\b`, "g"))];
  assert.equal(declarations.length, 1, `${tableName} table must exist exactly once`);
  let cursor = declarations[0].index + declarations[0][0].length;
  const prefix = /^\s*:\s*&\s*\[\s*&str\s*\]\s*=\s*&\s*\[/;
  const shape = prefix.exec(source.slice(cursor));
  assert.ok(shape, `${tableName} table must be a slice literal of type &[&str]`);
  cursor += shape[0].length;
  const skipSpace = () => {
    const ignored = /^(?:\s|\/\/[^\n]*)*/.exec(source.slice(cursor))[0];
    cursor += ignored.length;
  };
  const entries = [];
  skipSpace();
  while (source[cursor] !== "]") {
    const literal = /^"(?:[^"\\\r\n]|\\.)*"/.exec(source.slice(cursor));
    assert.ok(literal, `${tableName} entry must be a plain string literal near ${JSON.stringify(source.slice(cursor, cursor + 60))}`);
    let entry;
    try {
      entry = JSON.parse(literal[0]);
    } catch {
      assert.fail(`${tableName} entry must be a plain string literal: ${literal[0]}`);
    }
    assert.ok(entry.length > 0, `${tableName} entry must be a non-empty string literal`);
    entries.push(entry);
    cursor += literal[0].length;
    skipSpace();
    if (source[cursor] === "]") break;
    assert.equal(source[cursor], ",", `${tableName} entries must be separated by commas`);
    cursor += 1;
    skipSpace();
  }
  cursor += 1;
  skipSpace();
  assert.equal(source[cursor], ";", `${tableName} table must end with ];`);
  return entries.sort();
};

// Only repository attributes may protect the bytes bound by capsule manifests.
function checkWitAttributes(root, paths) {
  const env = Object.fromEntries(Object.entries(process.env)
    .filter(([key]) => !key.startsWith("GIT_") && key !== "XDG_CONFIG_HOME"));
  Object.assign(env, { GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null",
    GIT_CEILING_DIRECTORIES: dirname(root) });
  const relPaths = paths.map((path) => relative(root, path));
  const fields = execFileSync("git", ["-C", root, "-c", "core.attributesfile=",
    "check-attr", "-z", "text", "--", ...relPaths], { env, encoding: "utf8" }).split("\0");
  assert.equal(fields.pop(), "", "git check-attr must return NUL triplets");
  assert.equal(fields.length, relPaths.length * 3);
  for (let i = 0; i < relPaths.length; i += 1) {
    assert.deepEqual(fields.slice(i * 3, i * 3 + 3), [relPaths[i], "text", "unset"],
      `${relPaths[i]} must have -text in repository attributes`);
  }
}

// Product capsules carry the same contract as the Runtime and third-party builder.
export function checkBusV2CapsuleWits(root = repoRoot) {
  const wit = readFileSync(resolve(root, "elastos/wit-bus-v2/elastos-bus-v2.wit"));
  const sha256 = createHash("sha256").update(wit).digest("hex");
  let productCount = 0;
  const localWits = [];
  const skipDirs = new Set(["target", "target-build", "target-capsules", "node_modules", ".git"]);
  const scan = (dir, product) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      if (!entry.isDirectory() || skipDirs.has(entry.name)) continue;
      const capsule = resolve(dir, entry.name);
      const manifestPath = resolve(capsule, "capsule.json");
      let manifest;
      try {
        manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
      } catch (error) {
        if (error.code !== "ENOENT") throw error;
        scan(capsule, product);
        continue;
      }
      if (manifest.bus_contract !== "elastos:bus@2.0.0") continue;
      if (product) productCount += 1;
      const witDir = resolve(capsule, "wit");
      const localWit = resolve(witDir, "elastos-bus-v2.wit");
      localWits.push(localWit);
      assert.ok(lstatSync(witDir).isDirectory(), `${capsule}/wit must be a directory`);
      assert.ok(lstatSync(localWit).isFile(), `${localWit} must be a regular file`);
      assert.deepEqual(readdirSync(witDir).sort(), ["elastos-bus-v2.wit"],
        `${witDir} must contain only elastos-bus-v2.wit`);
      assert.ok(readFileSync(localWit).equals(wit),
        `every Bus v2 capsule carries a byte-identical WIT: ${capsule}`);
      assert.equal(manifest.wit_world_sha256, sha256, `${capsule} must bind the runtime WIT`);
      const source = readFileSync(resolve(capsule, "src/lib.rs"), "utf8");
      assert.match(source, /wit_bindgen::generate!\(\{\s*path:\s*"wit",\s*world:\s*"product-capsule-v2",?\s*\}\)/,
        `${capsule} must bind its local wit directory`);
      assert.ok(!source.includes("wit-bus-v2"), `${capsule} must use its local WIT`);
    }
  };
  for (const dir of ["capsules", "elastos/capsules"]) scan(resolve(root, dir), true);
  scan(resolve(root, "elastos/tests/fixtures/components"), false);
  assert.ok(productCount > 0, "at least one product Bus v2 capsule must exist");
  checkWitAttributes(root, localWits);
}

export function checkBusWit() {
  checkWitAttributes(repoRoot, ["elastos/wit/elastos-bus-v1.wit",
    "elastos/wit-bus-v2/elastos-bus-v2.wit", "examples/bus2-proof/wit/bus2.wit"]
    .map((path) => resolve(repoRoot, path)));
  checkBusV2CapsuleWits();
  // The isolated proof host supplies test credentials. Product launch admission
  // supplies actor identity and authority bounds, so its WIT omits that extension.
  const proofWit = readFileSync(resolve(repoRoot, "examples/bus2-proof/wit/bus2.wit"), "utf8")
    .replace("  record credential { kind: string, signer: string, subject-sha256: string, body: list<u8> }\n", "")
    .replace("interface credentials { use types.{credential}; presented: func() -> list<credential>; }\n", "")
    .replace("import ui; import credentials;", "import ui;");
  assert.equal(
    readFileSync(resolve(repoRoot, "elastos/wit-bus-v2/elastos-bus-v2.wit"), "utf8"),
    proofWit,
    "Bus v2 runtime WIT must match the proof WIT except its test credential extension",
  );
  const witPath = resolve(repoRoot, "elastos/wit/elastos-bus-v1.wit");
  const fixtureRoot = resolve(repoRoot, "elastos/tests/fixtures/components/bus-v1");
  const wit = readFileSync(witPath, "utf8");
  const witSha256 = createHash("sha256").update(wit).digest("hex");
  const fixtureManifest = JSON.parse(readFileSync(resolve(fixtureRoot, "capsule.json"), "utf8"));
  const fixtureArtifact = readFileSync(resolve(fixtureRoot, fixtureManifest.entrypoint));
  const componentBuilder = readFileSync(resolve(repoRoot, "scripts/build-component-capsule.sh"), "utf8");
  const productCatalog = readFileSync(resolve(repoRoot, "components.json"), "utf8");

  includes(wit, "package elastos:bus@1.0.0;");
  includes(wit, "Manifest contract id: elastos:bus@v1.");

  const world = section(wit, "world", "product-capsule-v1");
  for (const imported of ["runtime", "identity", "capabilities", "providers"]) {
    includes(world, `import ${imported};`, `world must import ${imported}`);
  }
  includes(world, "export lifecycle;", "world must export lifecycle");

  const requiredInterfaces = {
    runtime: ["info: func() -> runtime-info;"],
    identity: ["context: func() -> identity-context;"],
    capabilities: ["request: func(request: capability-request) -> result<capability-grant, bus-error>;"],
    providers: ["invoke: func(request: invoke-request) -> result<invoke-response, bus-error>;"],
    lifecycle: ["run: func() -> result<_, bus-error>;"],
  };
  for (const [interfaceName, required] of Object.entries(requiredInterfaces)) {
    const body = section(wit, "interface", interfaceName);
    for (const value of required) includes(body, value, `${interfaceName} must define ${value}`);
  }

  const providerRequest = section(wit, "record", "invoke-request");
  assert.ok(!/\bprovider\b/.test(providerRequest), "invoke request must select a resource, not a provider");

  assert.equal(fixtureManifest.runtime_abi, "elastos.component/v1");
  assert.equal(fixtureManifest.bus_contract, "elastos:bus@v1");
  assert.equal(fixtureManifest.execution, "component");
  assert.equal(fixtureManifest.wit_world_sha256, witSha256, "fixture must bind the checked-in WIT");
  assert.ok(!productCatalog.includes("bus-v1-conformance"), "test fixture must not enter components.json");

  const artifactText = fixtureArtifact.toString("latin1");
  for (const hostPath of [/\/Users\/[^/\0]+\//, /\/home\/[^/\0]+\//, /[A-Za-z]:\\Users\\/]) {
    assert.ok(!hostPath.test(artifactText), "component artifact must not embed a developer home path");
  }

  const v2WitSha256 = createHash("sha256")
    .update(readFileSync(resolve(repoRoot, "elastos/wit-bus-v2/elastos-bus-v2.wit")))
    .digest("hex");
  const v2FixtureRoot = resolve(repoRoot, "elastos/tests/fixtures/components/bus-v2");
  const v2FixtureManifest = JSON.parse(
    readFileSync(resolve(v2FixtureRoot, "capsule.json"), "utf8"),
  );
  const v2FixtureArtifact = readFileSync(resolve(v2FixtureRoot, v2FixtureManifest.entrypoint));

  assert.equal(v2FixtureManifest.runtime_abi, "elastos.component/v1");
  assert.equal(v2FixtureManifest.bus_contract, "elastos:bus@2.0.0");
  assert.equal(v2FixtureManifest.execution, "component");
  assert.equal(
    v2FixtureManifest.wit_world_sha256,
    v2WitSha256,
    "v2 fixture must bind the checked-in runtime WIT",
  );
  assert.ok(!productCatalog.includes("bus-v2-conformance"), "test fixture must not enter components.json");

  const v2ArtifactText = v2FixtureArtifact.toString("latin1");
  for (const hostPath of [/\/Users\/[^/\0]+\//, /\/home\/[^/\0]+\//, /[A-Za-z]:\\Users\\/]) {
    assert.ok(!hostPath.test(v2ArtifactText), "component artifact must not embed a developer home path");
  }

  for (const required of ["mktemp -d", "--locked", "--remap-path-prefix", "CARGO_TARGET_DIR"]) {
    includes(componentBuilder, required, `component builder must use ${required}`);
  }
  includes(
    componentBuilder,
    'COMPONENTIZE_ARGS+=("$BUS_CONTRACT")',
    "component builder must pass the bus contract to the componentize tool",
  );

  // Bus v2 guards: the runtime WIT must keep the product-capsule-v2 world and
  // the exact host interfaces the runtime binds, and the componentize tool plus
  // the runtime validator must admit exactly those interfaces.
  const v2WitPath = resolve(repoRoot, "elastos/wit-bus-v2/elastos-bus-v2.wit");
  const v2Wit = readFileSync(v2WitPath, "utf8");
  includes(v2Wit, "package elastos:bus@2.0.0;", "v2 WIT package declaration missing");
  const v2World = section(v2Wit, "world", "product-capsule-v2");
  const v2WorldImports = ["runtime", "identity", "capabilities", "providers", "clock", "random", "ui"];

  // The world must carry exactly these items: an extra import or export would
  // silently widen the authority the runtime binds.
  const worldItems = (body) => ({
    imports: [...body.matchAll(/\bimport\s+([^;{}]+);/g)].map((match) => match[1].trim()).sort(),
    exports: [...body.matchAll(/\bexport\s+([^;{}]+);/g)].map((match) => match[1].trim()).sort(),
  });
  const v2WorldItems = worldItems(v2World);
  assert.deepEqual(
    v2WorldItems.imports,
    [...v2WorldImports].sort(),
    "v2 world must import exactly the interfaces the runtime binds",
  );
  assert.deepEqual(
    v2WorldItems.exports,
    ["lifecycle"],
    "v2 world must export exactly the lifecycle interface",
  );

  const v2RequiredInterfaces = {
    types: [
      "variant bus-error { denied(string), not-found(string), invalid(string), unavailable(string), timeout(string), conflict(string), internal(string) }",
      "record grant { id: grant-id, %resource: resource-uri, actions: list<string>, expires-at-ms: option<u64> }",
    ],
    runtime: ["info: func() -> runtime-info;"],
    identity: ["context: func() -> identity-context;"],
    capabilities: [
      "request: async func(%resource: string, actions: list<string>, reason: string) -> result<grant, bus-error>;",
    ],
    providers: [
      "invoke: async func(request: invoke-request, body: option<stream<u8>>)",
      "-> result<tuple<invoke-status, stream<u8>, future<result<_, bus-error>>>, bus-error>;",
    ],
    clock: ["now-ms: func() -> u64;", "sleep-until-ms: async func(deadline: u64);"],
    random: ["fill: func(len: u32) -> list<u8>;"],
    ui: ["present: async func(document: list<block>) -> result<_, bus-error>;"],
    lifecycle: ["run: async func(events: stream<event>) -> result<_, bus-error>;"],
  };
  for (const [interfaceName, required] of Object.entries(v2RequiredInterfaces)) {
    const body = section(v2Wit, "interface", interfaceName);
    for (const value of required) includes(body, value, `v2 ${interfaceName} must define ${value}`);
  }

  // Guests import the seven world interfaces plus the types interface for the
  // shared record and variant definitions, so all eight names form the authority
  // table. The componentize tool and the runtime validator must both carry it.
  const expectedV2Table = [...v2WorldImports, "types"].map((name) => `elastos:bus/${name}@2.0.0`).sort();
  // The componentize binary and `elastos build-capsule` both include this module.
  // The allowlist lives here, so the gate has to read this file.
  const encoderSource = readFileSync(
    resolve(repoRoot, "elastos/crates/elastos-server/src/build_cmd/encode.rs"),
    "utf8",
  );
  assert.deepEqual(
    extractTable(encoderSource, "ALLOWED_BUS_V2_INTERFACES"),
    expectedV2Table,
    "componentize encoder table must match the v2 WIT world imports",
  );
  includes(
    encoderSource,
    '"elastos:bus/lifecycle@2.0.0"',
    "componentize encoder must require the lifecycle export",
  );
  const componentizeTool = readFileSync(
    resolve(repoRoot, "elastos/tools/componentize/src/main.rs"),
    "utf8",
  );
  includes(
    componentizeTool,
    "crates/elastos-server/src/build_cmd/encode.rs",
    "componentize tool must include the Bus v2 encoder",
  );
  const runtimeValidator = readFileSync(
    resolve(repoRoot, "elastos/crates/elastos-server/src/component.rs"),
    "utf8",
  );
  assert.deepEqual(
    extractTable(runtimeValidator, "ALLOWED_BUS_V2_IMPORTS"),
    expectedV2Table,
    "runtime admission table must match the v2 WIT world imports",
  );

  for (const stale of ["elastos.component-bus/v1", "component-bus-fixture"]) {
    assert.ok(!wit.includes(stale), `WIT contains stale identifier ${stale}`);
    assert.ok(!v2Wit.includes(stale), `v2 WIT contains stale identifier ${stale}`);
    assert.ok(!componentBuilder.includes(stale), `builder contains stale identifier ${stale}`);
  }

  const v2ProviderRequest = section(v2Wit, "record", "invoke-request");
  assert.ok(!/\bprovider\b/.test(v2ProviderRequest), "v2 invoke request must select a resource, not a provider");

  const forbiddenAuthorityPatterns = [
    /\bwasi:/i,
    /\bfilesystem\b/i,
    /\bpreopen\b/i,
    /\bpath\b/i,
    /\bnetwork\b/i,
    /\bsocket\b/i,
    /\btcp\b/i,
    /\budp\b/i,
    /\bhttp\b/i,
    /\burl\b/i,
    /\bgateway\b/i,
    /\benv\b/i,
    /\bprovider-id\b/i,
  ];
  for (const forbidden of forbiddenAuthorityPatterns) {
    assert.ok(!forbidden.test(wit), `WIT must not expose ${forbidden}`);
    assert.ok(!forbidden.test(v2Wit), `v2 WIT must not expose ${forbidden}`);
  }

  console.log(`PASS ElastOS Bus WIT sha256=${witSha256}; every Bus v2 capsule carries a byte-identical WIT`);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  checkBusWit();
}
