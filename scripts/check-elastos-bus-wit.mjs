#!/usr/bin/env node
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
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

// The removal paragraph must name the constant, the same calendar day, and
// the init refusal. A bare date elsewhere in the file does not count.
export function assertBusV1RemovalDateStated(doc, removalDate, label) {
  assert.match(removalDate, /^\d{4}-\d{2}-\d{2}$/, `${label} date must be YYYY-MM-DD`);
  const text = doc.replace(/\r\n/g, "\n");
  const marker = "BUS_V1_REMOVAL_DATE";
  const at = text.indexOf(marker);
  assert.ok(at >= 0, `${label} must name ${marker} beside ${removalDate}`);
  const before = text.lastIndexOf("\n\n", at);
  const after = text.indexOf("\n\n", at);
  const paragraph = text.slice(before < 0 ? 0 : before + 2, after < 0 ? text.length : after);
  assert.ok(
    paragraph.includes(removalDate),
    `${label} must state ${marker} ${removalDate} in the removal paragraph`,
  );
  assert.match(
    paragraph,
    /remov/i,
    `${label} must state removal in the same paragraph as ${marker}`,
  );
  const dates = paragraph.match(/\d{4}-\d{2}-\d{2}/g) ?? [];
  assert.deepEqual(
    dates,
    [removalDate],
    `${label} removal paragraph must name only ${removalDate}`,
  );
  const sentence = paragraph.replace(/\s+/g, " ");
  assert.ok(
    sentence.includes("`elastos init` refuses a Bus v1 scaffold"),
    `${label} must say elastos init refuses a Bus v1 scaffold on or after ${removalDate}`,
  );
}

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

// Access is a separate package. Pin the complete interface, including the
// field order and async result, independently of the free Bus world.
function checkAccessProof(runtime, encoder) {
  const wit = readFileSync(resolve(repoRoot, "elastos/wit-access/elastos-access-v0-1.wit"), "utf8");
  const expected = `
    package elastos:access@0.1.0;
    interface proof {
      record access-proof {
        item-id: string, holder: string, block: u64, session: string,
        nonce: list<u8>, expires-at: u64, checked-at: u64, signer-did: string, signature: list<u8>,
      }
      variant access-error { denied(string), invalid(string), unavailable(string), }
      holder: func() -> string;
      check: async func(nonce: list<u8>) -> result<access-proof, access-error>;
    }
  `;
  // Whole comment lines explain the interface and are no part of it.
  const normalize = (text) => text.replace(/^\s*\/\/.*$/gm, "").trim().replace(/\s+/g, " ");
  const checkWit = (text) => assert.equal(normalize(text), normalize(expected), "access proof WIT drift");
  checkWit(wit);
  // Run the negative checks in the normal CI bus-wit step.
  for (const word of new Set(expected.match(/[\w.-]+/g))) {
    assert.throws(() => checkWit(wit.replace(word, "changed")), /access proof WIT drift/);
  }

  const name = "elastos:access/proof@0.1.0";
  for (const [file, source] of [["component.rs", runtime], ["encode.rs", encoder]]) {
    const checkName = (text) => {
      const declarations = text.match(/^(?:pub )?const ELASTOS_ACCESS_IMPORT\b.*$/gm);
      const visibility = file === "component.rs" ? "pub " : "";
      assert.deepEqual(declarations, [`${visibility}const ELASTOS_ACCESS_IMPORT: &str = "${name}";`],
        `${file} access import drift`);
    };
    checkName(source);
    assert.throws(() => checkName(source.replaceAll(name, name + "1")), /access import drift/);
  }
}

export function checkMessagingWit(messagingWit, proofMessagingWit) {
  assert.equal(
    messagingWit,
    proofMessagingWit,
    "messaging WIT copies must match",
  );
  // Compare all declarations in order. A comment cannot supply a missing case
  // and a reserved name in a comment cannot authorize a new interface.
  const declarations = (wit) => wit.replace(/\/\/[^\n]*/g, "").trim().replace(/\s+/g, " ");
  assert.equal(declarations(messagingWit), declarations(`
    package elastos:messaging@0.1.0;
    interface types {
      type person = string;
      type message-id = string;
      type webspace-ref = string;
      variant messaging-error {
        unreachable(string), busy(string), rejected(string), no-capability(string),
        offline(string), timeout(string), payload-too-large(string),
      }
      variant inbox-event {
        received(tuple<message-id, person, string, list<webspace-ref>>), delivered(message-id), read(message-id),
      }
    }
    interface inbox {
      use types.{person, message-id, webspace-ref, messaging-error, inbox-event};
      send: async func(to: person, body: string, attachments: list<webspace-ref>) -> result<message-id, messaging-error>;
      next-event: async func() -> result<inbox-event, messaging-error>;
    }
  `), "messaging declarations changed from the elastos:messaging@0.1.0 contract");
  for (const reserved of ["voicecall", "videocall", "email", "streaming"]) {
    includes(messagingWit, reserved, `messaging WIT must reserve ${reserved}`);
  }
  assert.ok(
    !messagingWit.includes("elastos:carrier"),
    "messaging WIT must not name a low-level call package",
  );
  assert.ok(!/\btarget-did\b/.test(messagingWit), "messaging WIT must address a person");
}

export function checkBusWit() {
  // The isolated proof host supplies test credentials. Product launch admission
  // supplies actor identity and authority bounds, so its WIT omits that extension.
  const proofWit = readFileSync(resolve(repoRoot, "examples/bus2-proof/wit/bus2.wit"), "utf8")
    .replace("  record credential { kind: string, signer: string, subject-sha256: string, body: list<u8> }\n", "")
    .replace("interface credentials { use types.{credential}; presented: func() -> list<credential>; }\n", "")
    .replace("import ui; import modules; import credentials;", "import ui; import modules;");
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
  // `elastos capsule build` refuses an app whose copy of the contract differs.
  const partsRoot = resolve(repoRoot, "examples/app-parts");
  assert.equal(
    JSON.parse(readFileSync(resolve(partsRoot, "capsule.json"), "utf8")).wit_world_sha256,
    v2WitSha256,
    "the app-parts example must bind the checked-in runtime WIT",
  );
  assert.equal(
    createHash("sha256").update(readFileSync(resolve(partsRoot, "wit/elastos-bus-v2.wit"))).digest("hex"),
    v2WitSha256,
    "the app-parts example must carry the runtime WIT",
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
  const v2WorldImports = ["runtime", "identity", "capabilities", "providers", "clock", "random", "ui", "modules"];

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
    modules: [
      "inputs: func() -> result<bundle-inputs, bus-error>;",
      "instantiate: async func(name: string, module: list<u8>, input: list<u8>) -> result<list<u8>, bus-error>;",
    ],
    lifecycle: ["run: async func(events: stream<event>) -> result<_, bus-error>;"],
  };
  for (const [interfaceName, required] of Object.entries(v2RequiredInterfaces)) {
    const body = section(v2Wit, "interface", interfaceName);
    for (const value of required) includes(body, value, `v2 ${interfaceName} must define ${value}`);
  }

  // Until the 3.0 release each package says the same as the one source, so a
  // change reaches every app once.
  const lines = (body) => body.split("\n").map((line) => line.replace(/\/\/.*/, "").trim())
    .filter((line) => line && !line.startsWith("use elastos:core/types@") && !["use types.{bus-error, grant-id};", "use types.{bus-error};"].includes(line));
  const packages = { "core-0.1": Object.keys(v2RequiredInterfaces).filter((name) => !["ui", "modules"].includes(name)), "ui-0.2": ["ui"], "modules-0.1": ["modules"] };
  for (const [folder, names] of Object.entries(packages)) {
    const text = readFileSync(resolve(repoRoot, `elastos/wit/packages/${folder}/package.wit`), "utf8");
    for (const name of names) {
      assert.deepEqual(
        lines(section(text, "interface", name)),
        lines(section(v2Wit, "interface", name)),
        `${folder} must say the same as the Bus v2 WIT about ${name}`,
      );
    }
  }

  const messagingWitPath = resolve(
    repoRoot,
    "elastos/wit-bus-v2/deps/elastos-messaging-0.1.0/package.wit",
  );
  const proofMessagingWitPath = resolve(
    repoRoot,
    "examples/bus2-proof/wit/deps/elastos-messaging-0.1.0/package.wit",
  );
  const messagingWit = readFileSync(messagingWitPath, "utf8");
  checkMessagingWit(messagingWit, readFileSync(proofMessagingWitPath, "utf8"));

  // Guests import the eight world interfaces plus the types interface for the
  // shared record and variant definitions. Messaging comes only with its own pin.
  // The componentize tool and the runtime validator must both carry that table.
  const expectedV2Table = [
    ...[...v2WorldImports, "types"].map((name) => `elastos:bus/${name}@2.0.0`),
  ].sort();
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
  checkAccessProof(runtimeValidator, encoderSource);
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
    assert.ok(!forbidden.test(messagingWit), `messaging WIT must not expose ${forbidden}`);
  }

  // Bus v1 removal date: one constant in manifest.rs, the same calendar day in
  // the removal paragraph of both capsule docs, next to BUS_V1_REMOVAL_DATE.
  // The check fails closed when any of the three disagree.
  const manifestSource = readFileSync(
    resolve(repoRoot, "elastos/crates/elastos-common/src/manifest.rs"),
    "utf8",
  );
  const removalDateMatch = manifestSource.match(
    /\bpub const BUS_V1_REMOVAL_DATE\s*:\s*&str\s*=\s*"(\d{4}-\d{2}-\d{2})"\s*;/,
  );
  assert.ok(removalDateMatch, "BUS_V1_REMOVAL_DATE missing");
  const removalDate = removalDateMatch[1];
  const authoringDoc = readFileSync(
    resolve(repoRoot, "docs/CAPSULE_AUTHORING.md"),
    "utf8",
  );
  const modelDoc = readFileSync(resolve(repoRoot, "docs/CAPSULE_MODEL.md"), "utf8");
  // The constant is the removal day. Both capsule docs must state that same
  // day. This gate does not pin the wording of the Rust comment.
  assertBusV1RemovalDateStated(authoringDoc, removalDate, "CAPSULE_AUTHORING.md");
  assertBusV1RemovalDateStated(modelDoc, removalDate, "CAPSULE_MODEL.md");

  console.log(`PASS ElastOS Bus WIT sha256=${witSha256}`);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  checkBusWit();
}
